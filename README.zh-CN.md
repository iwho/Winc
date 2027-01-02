<p align="center">
  <img src="./xtask/assets/krabo/icon.svg" alt="Krabo" width="112" />
</p>

<h1 align="center">Krabo</h1>

<p align="center">
  一个人，一支 AI 研发团队。<br/>
  Krabo 是开源的原生桌面研发工作台。让多个 Bot 在独立的 Git 工作树中并行开发，在同一窗口查看代码差异、审查意见和待确认的操作。
</p>

<p align="center">
  <a href="./README.md">English</a> | 简体中文
</p>

<p align="center">
  <a href="https://krabo.dev"><img alt="Website" src="https://img.shields.io/badge/Website-krabo.dev-FD5541" /></a>
  <a href="https://github.com/iwho/krabo/releases/tag/ade-v0.6.3"><img alt="Release" src="https://img.shields.io/badge/Release-ade--v0.6.3-blue" /></a>
  <a href="https://github.com/DEEIX-AI/Winc"><img alt="Upstream" src="https://img.shields.io/badge/Upstream-DEEIX--AI%2FWinc-black" /></a>
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue" /></a>
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux%20%7C%20Windows-555" />
</p>

<p align="center">
  <a href="https://krabo.dev">krabo.dev</a> ·
  <a href="https://github.com/iwho/krabo/releases/tag/ade-v0.6.3">下载发布页（ade-v0.6.3）</a> ·
  <a href="#升级与回退指南">升级与回退</a> ·
  <a href="#从源代码构建">从源码构建</a> ·
  <a href="https://github.com/DEEIX-AI/Winc">上游 Winc</a>
</p>

<p align="center">
  <a href="./assets/workbench.webp"><img src="./assets/workbench.webp" width="100%" alt="Krabo 工作台：确认全局搜索方案后，架构师将开发任务派到独立工作树，右侧显示运行进度。" /></a>
</p>

## 快速开始

1. **选择安装包** — 从下载列表选择与你的系统和处理器匹配的版本。升级前退出旧版并备份配置。
2. **连接一个助手** — 例如，安装 Codex CLI，运行 codex login，确认终端能找到 codex，再在 Krabo 中选择 Codex。
3. **创建第一个 Bot** — 打开一个测试仓库，创建负责审查的 Bot，指定工作目录。试着问它「请找出项目的测试入口，列出文件路径和运行命令，先不要修改文件。」

[下载安装包](https://github.com/iwho/krabo/releases/tag/ade-v0.6.3) · [其他助手配置](#准备本机-agent-cli)

## 协作示例 · 为编辑器增加全局搜索

1. **拆解** — 目标是增加全局搜索。架构师先约定搜索结果包含文件、行号和匹配文本。
2. **并行开发** — 一个 Bot 在工作树 A 实现文件搜索，另一个在工作树 B 开发结果列表和点击跳转。
3. **审查与决策** — 审查员检查忽略规则，测试员验证空结果和中文匹配。你查看差异和测试记录，再决定是否合入。

## 下载、三平台入口与重要说明

### 官网与发布页

- 官网（已上线）：**[https://krabo.dev](https://krabo.dev)** — 官方下载入口与版本说明。
- 正式发布页：**[https://github.com/iwho/krabo/releases/tag/ade-v0.6.3](https://github.com/iwho/krabo/releases/tag/ade-v0.6.3)**

与 `main` 主干保持一致，Krabo 采用 **krabo-only** 打包（基于 `winc-ade` 与 `winc-pty` 构建，不再随包附带旧版 `winc-ade` 或 `winc-aded`）。`.github/workflows/ade-release.yml` 在 `ade-v*` 标签上构建三平台归档，正式发布的 `ade-v0.6.3` 同时附带 Apple Silicon 安装镜像（`Krabo-v0.6.3-macos-arm64.dmg`），`SHA256SUMS` 最终覆盖全部四个文件：

- **macOS arm64 安装镜像（Apple Silicon）**：[`Krabo-v0.6.3-macos-arm64.dmg`](https://github.com/iwho/krabo/releases/download/ade-v0.6.3/Krabo-v0.6.3-macos-arm64.dmg) — 临时签名（ad-hoc）、未经 Apple 公证，且**不含 SSH 远端服务（`winc-server`）**。
- **Windows x64 便携归档**：[`Krabo-v0.6.3-windows-x64-portable.zip`](https://github.com/iwho/krabo/releases/download/ade-v0.6.3/Krabo-v0.6.3-windows-x64-portable.zip) — 内含 `krabo.exe`、`winc-pty.exe`、`conpty.dll`、`OpenConsole.exe`、`data/README.txt`、`LICENSE` 与 `NOTICE`。
- **macOS arm64 归档**：[`Krabo-v0.6.3-macos-arm64.tar.gz`](https://github.com/iwho/krabo/releases/download/ade-v0.6.3/Krabo-v0.6.3-macos-arm64.tar.gz) — 内含 `krabo`、`winc-pty`、`LICENSE` 与 `NOTICE`。
- **Linux x64 归档**：[`Krabo-v0.6.3-linux-x64.tar.gz`](https://github.com/iwho/krabo/releases/download/ade-v0.6.3/Krabo-v0.6.3-linux-x64.tar.gz) — 内含 `krabo`、`winc-pty`、`LICENSE` 与 `NOTICE`。
- **校验清单（必附）**：[`SHA256SUMS`](https://github.com/iwho/krabo/releases/download/ade-v0.6.3/SHA256SUMS) — 覆盖上述全部四个发布文件。

**下载与校验**：从 **[krabo.dev](https://krabo.dev)** 或 **[ade-v0.6.3 发布页](https://github.com/iwho/krabo/releases/tag/ade-v0.6.3)** 下载对应平台的安装包与 `SHA256SUMS`，启动前请核对 SHA-256 校验值：

```bash
# 四个发布文件与 SHA256SUMS 位于同一目录时：
sha256sum -c SHA256SUMS          # Linux（GNU coreutils）
shasum -a 256 -c SHA256SUMS      # macOS

# 仅下载单个文件时，计算哈希并与 SHA256SUMS 中对应行比对：
shasum -a 256 Krabo-v0.6.3-macos-arm64.dmg
# Windows PowerShell：Get-FileHash Krabo-v0.6.3-windows-x64-portable.zip -Algorithm SHA256
```

### 三平台 `krabo` 入口与 CLI

| 平台 | 主程序入口与 CLI | 终端辅助进程 | 可选独立守护进程（仅源码构建） |
| --- | --- | --- | --- |
| macOS | `krabo`（`Krabo.app/Contents/MacOS/krabo`） | `winc-pty` | `winc-aded`（`-p winc-ade-runtime`） |
| Linux | `krabo` | `winc-pty` | `winc-aded`（`-p winc-ade-runtime`） |
| Windows | `krabo.exe` | `winc-pty.exe` | `winc-aded.exe`（`-p winc-ade-runtime`） |

- `winc-ade` crate（`default-run = "krabo"`）当前**仅产出 `krabo`**（已移除旧版 `winc-ade` 兼容二进制入口以统一 krabo-only 打包），支持以下子命令与参数：
  - `workspaces`
  - `dispatch`（含 `status`、`cancel`、`retry`）
  - `item`
  - `bot`
  - `schedule`
  - `-v` / `--version`（以 `krabo` 启动时输出 `krabo 0.6.3`，经典 `winc` 仍输出 `winc 0.6.3`）
- 默认以单进程模式在 GUI 内自动启动回环 IPC 监听（可通过 `krabo-state.json` 中的 `ui.ipcEnabled` 或环境变量 `WINC_ADE_IPC=0/1` 控制），发现文件默认写入 `krabo-ipc.json`（CLI 发现逻辑在缺少时兼容回退旧版 `winc-aded.json`）。设置 `WINC_ADE_DAEMON=1` 后可改连独立 `winc-aded` 守护进程（需单独执行 `cargo build --release --locked -p winc-ade-runtime` 构建）。
- 经典编辑器入口 `winc` 在单独构建 `-p winc` 时仍可照常使用。
- macOS `Krabo.app` 打包自 `xtask/assets/krabo/icon.svg` 生成的 `krabo.icns`；Windows MSVC 构建（`crates/winc-ade/build.rs`）向 `krabo.exe` 嵌入 `xtask/assets/krabo/krabo.ico`。

> [!WARNING]
> **无自动更新、非公证**
> - **无应用内自动更新**：Krabo 构建刻意不注入 `WINC_UPDATE_CHANNELS`、`WINC_UPDATE_PUBLIC_KEY`，也不打包 macOS `Sparkle.framework` / `WincUpdateFeeds`，避免官方 `winc.si` 更新覆盖当前版本。升级请从 GitHub Releases 手动下载替换。
> - **非公证（未通过 Apple 公证）**：正式发布的 `Krabo-v0.6.3-macos-arm64.dmg` 与本机 macOS 构建均使用临时签名（ad-hoc），无 Apple Developer ID 公证，且 DMG 不含 SSH 远端服务。从网络下载的 macOS 副本首次打开可能需要在系统安全设置中手动放行。下载后请先核对发布页提供的 `SHA256SUMS`。

## Krabo 核心能力

Krabo（主程序 `krabo`，由 `winc-ade` crate 构建）完整继承上游 Winc 编辑器引擎（`winc`），并内置以下能力：

- **原生浮动岛桌面工作台**：基于 Rust + `cpui-render` 构建左导航（`nav`）、主对话区（`main`）、右侧 `review` / `tools` / `bot` / `terminal` 分栏与底部状态栏（含代理状态指示与设置），零 Electron / WebView 负担。
- **Bot 一等公民（Bot Home 与纯 Rust 内置记忆）**：每个 Bot 拥有独立控制目录 `<krabo_state_dir>/bots/<id>/`，存放托管文件（`bot.json`、`AGENTS.md`、`CLAUDE.md`（`@AGENTS.md`）以及指向 `skills/` 的 `.agents/skills` / `.claude/skills` 链接）与用户/Bot 资产（`SOUL.md`、`MEMORY.md`、`memory/<topic>.md`）。外部项目目录（`workspace_dir`）严格隔离，不会污染 Git 仓库。纯 Rust 内置记忆引擎提供敏感信息过滤、去重、关键词/中文 bigram 召回与 Token 预算裁剪。
- **Bot 协作与交付流**：
  - 隔离 Git Worktree 派工（`dispatch`，含 `status` / `cancel` / `retry`）、任务单（`item`）、Bot 管理（`bot`）与定时任务（`schedule`）；
  - 交付概览动作卡片与按钮、统一 Inbox 通知、Bot 对话轻量实施确认弹窗，以及工作区对话 `@bot` 点名引用；
  - 右栏按上下文隔离（Bot 与工作树各自独立视图），支持右侧边栏原生终端。
- **原生多后端 Agent 集成**：
  - 原生支持 **Codex**（`codex app-server`）；
  - 基于 **ACP v1（Agent Client Protocol）** 接入 **Claude**（`claude-agent-acp`）、**Antigravity**（`agy acp`）与 **OpenCode**（`opencode acp`），支持跨工作树后端进程池复用；
  - 多会话标签、即时草稿标签、无阻塞预热、细粒度审批卡片、按轮次 Revert 检查点、流式语法高亮 Markdown、文件引用直达编辑器行号或原生 hunk 级 / 并排词级 **Git Diff**，以及 **Plan / Review / Compact** 工作流。
- **Krabo 品牌隔离**：欢迎页、关于页（已隐藏上游社区 / Discord / 赞助链接）、macOS `Krabo.app` 与 Windows `krabo.exe` 均采用 Krabo `01` 图标（macOS 使用 `xtask/assets/krabo/icon.svg`，Windows 使用 `xtask/assets/krabo/krabo.ico`），菜单与 `krabo --version` 输出统一为 `Krabo` 品牌并保留上游 Winc 归属声明。

> 架构与配置文档：
> [Krabo 工作流](docs/architecture/krabo-workflow.md) ·
> [上游同步防丢校验](docs/architecture/upstream-sync.md) ·
> [Bot Home 与内置记忆](docs/architecture/bot-home.md) ·
> [Bot 协作与派工](docs/architecture/bot-coordination.md) ·
> [ADE 运行时](docs/architecture/ade-runtime.md) ·
> [ADE 界面架构](docs/architecture/ade-ui.md) ·
> [ADE 右栏终端](docs/architecture/ade-right-terminal.md) ·
> [Agent 运行时](docs/architecture/agent-runtime.md) ·
> [Winc Agent 配置说明](crates/winc-agent/README.md) ·
> [与 Zed 及其他工具对比](crates/winc-agent/COMPARISON.zh-CN.md)。

## 常见问题

1. **支持哪些助手？费用怎么算？** — 可接入 Codex、Claude、Antigravity 和 OpenCode。登录、额度和费用取决于所选服务。
2. **代码和记忆放在哪里？** — 代码保存在项目工作区，Bot 的职责和记忆保存在本机 Bot Home。助手可能将上下文发送给模型服务，请先检查服务配置与项目授权。
3. **如何控制改动？** — 先限定工作目录和助手权限。合入前查看 Git 差异和测试结果。工作树能分隔改动，但不能替代权限控制。
4. **如何从旧版升级？** — 先退出旧版并备份数据和配置，核对下载页的校验值及签名说明。请勿同时运行两个版本。

## 升级与回退指南

标准安装下，Krabo 状态目录已迁至同级的 `krabo/` 目录（与经典版 `winc/` 状态目录分离），`config.json` 仍沿用原有平台配置目录：

| 平台 | Krabo 状态目录 | 配置文件（`config.json`） |
| --- | --- | --- |
| macOS | `~/Library/Application Support/krabo/` | `~/Library/Application Support/winc/config.json` |
| Linux | `$XDG_STATE_HOME/krabo/`（默认 `~/.local/state/krabo/`） | `$XDG_CONFIG_HOME/winc/config.json`（默认 `~/.config/winc/config.json`） |
| Windows | `%LOCALAPPDATA%\krabo\`（便携版使用 `<exe_dir>\data\`） | `%APPDATA%\winc\config.json`（便携版使用 `<exe_dir>\data\config.json`） |

Krabo 状态目录内关键文件：`krabo-state.json`（schema v1）、`delivery.json`、`bots/`、`nav-tree.json` 与 `krabo-ipc.json`。

**自动平滑迁移**：启动时 `krabo`（以及独立 `winc-aded`）会执行一次非破坏性、幂等的迁移（`crates/winc-ade-runtime/src/store.rs` 中的 `migrate_legacy_data()`），仅在旧位置存在且新位置不存在时复制以下内容：

- `ade-state.json` → `krabo-state.json`（原子文件复制）
- `ade-nav-tree.json` → `nav-tree.json`（原子文件复制）
- `ade-delivery.json` → `delivery.json`（原子文件复制）
- `ade-bots/` → `bots/`（经 `.bots.migrating` 暂存后重命名；指向原 `ade-bots/` 路径的符号链接会重写到 `bots/` 下）

迁移不会覆盖目标位置已有的文件或目录，也不会删除旧版 `winc/ade-*` 数据以便回退。`winc-aded.json` 不会迁移；CLI 发现逻辑优先读取 `krabo-ipc.json`，缺失时兼容回退至旧版 `winc-aded.json`。Windows 便携版保持自包含在 `<exe_dir>\data\` 内，`krabo_state_dir()` 与旧目录相同，启动时会在 `data\` 内就地执行相同的非破坏性复制。

> [!IMPORTANT]
> 升级时请严格遵循以下步骤：
> 1. **先备份**：替换程序前先完整备份 `krabo/` 状态目录与旧版 `winc/` 数据目录（或 Windows 便携版 `data\` 目录）。
> 2. **关闭旧实例**：完全退出正在运行的 `Krabo`、旧版 `winc-ade` 以及任何独立的 `winc-aded` 守护进程。
> 3. **让启动迁移完成**：替换应用包或可执行文件后启动新版 `krabo`，旧版 `winc/ade-*` 数据会自动复制到新目录——验证完成前请勿删除旧目录。
> 4. **禁止双开**：请勿同时运行旧版 `winc-ade` 与新版 `krabo`（或多个版本实例），以免造成状态覆盖或 IPC 发现文件冲突。
> 5. **可回退**：保留旧版程序与升级前备份。由于迁移不会删除或修改旧版 `winc/ade-*` 数据，如需回退只需完全退出新版 `krabo`，恢复旧版程序并重新启动即可。请注意，升级后在新版中产生的修改写入 `krabo/`（便携版为新文件名及 `bots/`），不会回写到旧版 `ade-*` 文件；如需回到某一历史状态，再从备份恢复。

## 致谢与项目背景

首先诚挚感谢开源项目 **[DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc)**（`GPL-3.0-or-later`，Copyright 2026 Chenyme and DEEIX AI）以及 **[CPUI](https://github.com/DEEIX-AI/cpui)**（`cpui-render`）。Winc 用 Rust 与自研 CPU 渲染引擎打造了极轻快的桌面编辑器底座——约 0.1 秒冷启动、打开百兆文件仅占约 35 MB 内存，每一次滚动、跳转与差异对比都即时跟手。

### 分支模型与上游关系

上游 `DEEIX-AI/Winc` 专注纯粹、极速的通用编辑器，不在主线内置 Agent 侧边栏。Krabo 尊重上游路线，并在其核心底座之上构建原生多 Bot AI 研发工作台：

- **`main`** 为 Krabo 日常主干（`feature/*`、`fix/*`、`release/*` 与经审查的上游同步分支均合入 `main`；Bot 派工须显式传入 `--base main`）；
- **`winc-ade`** 仅保留历史提交，不再作为新的日常主干；
- **`dev`** 保留用于上游镜像与既有 CI 规则兼容；
- **`upstream/*`** 用于引入并审查来自 `DEEIX-AI/Winc` 的变更，验证后再合回 `main`（当前已同步至上游 `v0.4.408`）。

完整规范见 [Krabo 分支、CI 与协作规范](docs/architecture/krabo-workflow.md) 与 [上游同步防丢校验](docs/architecture/upstream-sync.md)。

## 从源代码构建

需要 Rust `1.99.1`（根目录 `rust-toolchain.toml` 会自动选用）：

```bash
git clone -b main https://github.com/iwho/krabo.git
cd krabo

# 构建 Krabo（krabo）与终端辅助进程（winc-pty）—— 与 ade-release.yml 一致
cargo build --locked --release -p winc-ade -p winc-pty

# 可选：单独构建独立回环守护进程（winc-aded）
cargo build --locked --release -p winc-ade-runtime

# 直接运行 Krabo（default-run = "krabo"）
cargo run --locked --release -p winc-ade

# 可选：构建经典 Winc 编辑器（含 Agent 侧边栏）
cargo build --locked --release -p winc -p winc-pty
cargo run --locked --release -p winc -- <路径>
```

请将 `krabo` 与 `winc-pty` 放在同一目录（如 `target/release/`）以正常启用内置终端。Windows 上如需准备 ConPTY 组件，请执行：

```powershell
./release/windows/conpty.ps1 -Destination target/release -Target x86_64-pc-windows-msvc
```

### macOS 本机打包（临时签名，非公证）

```bash
cargo xtask app                # 输出 target/release/bundle-krabo-app/Krabo.app（dev.krabo.app，主程序 krabo）
cargo xtask dmg                # 输出 target/release/bundle-krabo-dmg/Krabo-<版本>-<架构>.dmg
cargo xtask krabo-icon <路径>  # 从 xtask/assets/krabo/icon.svg 生成全尺寸 macOS .icns
cargo xtask krabo-ico <路径>   # 从 xtask/assets/krabo/icon.svg 生成多尺寸 Windows .ico

# 安装到 /Applications/Krabo.app 并校验签名（与经典 /Applications/winc.app 互不覆盖）
rm -rf /Applications/Krabo.app && ditto target/release/bundle-krabo-app/Krabo.app /Applications/Krabo.app
codesign --verify --deep --strict /Applications/Krabo.app
```

Windows 便携版在可执行文件（`krabo.exe` / `winc.exe`）同级存在 `data` 目录时，会将设置、状态与备份保存在该目录中；没有该目录时回退到系统用户目录。

### 准备本机 Agent CLI

| 后端 | 启动命令 | 本机准备 |
| --- | --- | --- |
| Codex | `codex app-server` | 安装 Codex CLI 并运行 `codex login`（可在 `config.json` 中用 `agent.executable` 指定路径） |
| Claude | `claude-agent-acp` | 运行 `npm install -g @agentclientprotocol/claude-agent-acp`，按本机说明配置 Claude 登录凭据 |
| Antigravity | `agy acp` | 安装 Antigravity CLI，运行 `agy acp --login` 并确保 `agy` 在 `PATH` 中 |
| OpenCode | `opencode acp` | 安装 OpenCode CLI，确保 `opencode` 在 `PATH` 中，并运行 `opencode auth login` |

更多后端说明与排查详见 [crates/winc-agent/README.md](crates/winc-agent/README.md)。

---

## 继承自上游 Winc 的核心编辑底座

以下性能基线与基础编辑能力均继承自上游 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc)。

### 性能基线

| 指标 | 结果 |
| --- | --- |
| 冷启动到第一帧 | 95 ms |
| 打开 100 MB 文件时的内存占用 | 35 MB |
| 打开 3.9 GB、4100 万行的文件 | 154 ms |
| 按键到画面更新 | 1.0 ms |
| 滚动时每帧耗时 | 0.6 ms |

以上数据为上游 Winc 在 macOS 上测得，实际表现随硬件与系统负载略有差异。

### 核心功能

| 方面 | 能力 |
| --- | --- |
| 编辑 | 多光标、查找替换、拆分窗格、系统输入法、GB 级文件中流畅滚动、交互式颜色选择器，以及可用于预览、文件树和 Git 日志的 Vim 模式 |
| 语法 | 常见编程语言、标记语言、数据和配置格式的高亮，以及不依赖语言服务器的跳转定义和查找用法 |
| LSP | 语言服务器协议支持：补全、悬停提示、诊断、内联提示、跳转定义、查找引用、重命名和代码操作，支持内置及项目级自定义服务器 |
| 格式化 | 调用 rustfmt、Prettier、Black、Ruff、gofmt 等外部工具格式化整个文件 |
| 预览 | 支持实时编辑、大纲、公式和 Mermaid 图的 Markdown 预览，以及图片、SVG、PDF 和 LaTeX（macOS 和 Windows；Linux 上预览 PDF 需安装 poppler-utils）、Word 文档、表格，随时切回源代码 |
| Git | 多仓库与工作树支持、并排差异（词级高亮）、在一个标签页中查看全部未提交的更改、暂存区或勾选提交、按块暂存、推送、含分支树与工作区对比的提交图、逐行追溯 |
| 项目 | 文件树、快速打开、遵循 `.gitignore` 与 `files.exclude` 的项目搜索，可在侧栏或对话框中使用，结果以列表或树形显示 |
| 终端 | 内置终端，支持拆分窗格、标签页组、独立浅/深色主题，自动加载项目内的 Python 虚拟环境；在 `.winc/run.json` 中保存运行配置，或在终端中直接运行当前的 Python、shell 脚本 |
| 远程 | SSH 远程：在 Linux、macOS 和 Windows 主机的目录中编辑、搜索、格式化、使用 Git 和终端；Windows 上可打开 WSL 发行版中的目录（`Krabo-v0.6.3-macos-arm64.dmg` 不含 SSH 远端服务 `winc-server`） |
| 插件 | 可扩展插件系统，支持自定义命令、主题、语言和语言服务器 |
| 界面 | 多套内置浅色和深色主题，支持用 JSON 文件自定义主题，完整的英文、简体中文和繁体中文界面 |
| 模块 | Git、终端、SSH 远程、LSP 和插件均可单独关闭；首次启动时在开始页设置外观、主题、语言和模块 |
| 更新 | Krabo / Fork 版默认禁用 `winc.si` 官方自动更新，请从 [Releases](https://github.com/iwho/krabo/releases/tag/ade-v0.6.3) 手动升级 |

触摸屏上可点按按钮和定位光标、双击选词、滑动滚动、拖动滚动条和分隔条，长按 500 毫秒打开右键菜单。Windows 上的标题栏和窗口边缘也支持触摸操作，吸附效果与鼠标一致。

图片、SVG 和 PDF 预览可按住 Ctrl（macOS 为 ⌘）滚动、双指捏合，或按 Ctrl/⌘ 加 `+`、`-`、`0` 缩放，鼠标所指的位置保持不动。放大后滚动或拖动查看，双击恢复适应窗口。

### 经典编辑器命令行（`winc`）

```bash
winc .                  # 打开当前目录
winc -a .               # 将当前目录添加到当前窗口
winc file.rs:12:5       # 打开文件并跳到指定的行和列
winc file.rs 12 5       # 行列号也可分开写，与已有文件或目录同名时优先按路径打开
winc --wait file        # 等标签页关闭后再退出，例如作为 Git 的编辑器
cargo build 2>&1 | winc -   # 读取标准输入
```

macOS 上的应用由系统启动，不继承 shell 的环境变量；需要保留时使用 `winc --new-instance`（同样适用于携带登录状态的 Agent CLI）。

## 开发与模块架构

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo test --workspace --locked --no-fail-fast
cargo xtask test --all              # macOS / Linux：含分层、1500 行上限与测试
cargo xtask bench                   # 测启动、内存、滚动，对照性能预算
cargo xtask locate token_summary --area agent
cargo xtask docs --check            # 校验 AGENTS.md 与架构检索地图
cargo xtask boundary --scope agent --strict
```

让 AI Agent 修改或排查代码时，从 [AGENTS.md](AGENTS.md) 和 [上下文检索地图](docs/architecture/context-map.md) 开始。定位命令只输出限定数量的 `路径:行号`，定义优先，测试和生成代码排在最后。

界面由 Rust 编写，窗口用 `winit`，渲染由 [CPUI](https://github.com/DEEIX-AI/cpui) 的渲染层 `cpui-render` 在 CPU 上完成。代码按 crate 分层：

| crate | 职责 |
| --- | --- |
| `winc-ade` | **（Krabo）** 可执行文件入口：统一产出 `krabo`（`default-run = "krabo"`） |
| `winc-ade-app` | **（Krabo）** 浮动岛桌面外壳、Bot 管理界面、统一搜索与审阅/工具/Bot/终端分栏 |
| `winc-ade-runtime` | **（Krabo）** 无界面运行时：Bot Home 与纯 Rust 内置记忆引擎、`krabo-state.json` 持久化与旧数据迁移、Worktree/Diff/交付、定时任务与可选 `winc-aded` 守护进程 IPC |
| `winc-agent` | **（Fork 增量）** 与界面无关的 Agent 客户端：Codex App Server、ACP v1 协议、共享进程池、会话、审批与事件抽象 |
| `winc-core` | 文本、编辑、撤销、差异等与界面无关的基础 |
| `winc-syntax` | 语法高亮：内置 `limn` 语法与运行时混合 DFA 语言定义 |
| `winc-search` | 项目搜索、`.gitignore` 与 `files.exclude` 过滤、后台搜索工作线程 |
| `winc-lsp` | 语言服务器协议客户端、服务生命周期与协议类型 |
| `winc-editor` | 文档、文件树、Git、格式化等编辑器逻辑 |
| `winc-emoji` | Emoji 元数据与查找表 |
| `winc-vim` | Vim 模式的无界面部分：按键记法、命令表、命令的解析与求值 |
| `winc-backend` | 文件系统的访问入口，区分本机路径与远端主机上的路径 |
| `winc-server` | 运行在远端主机上的服务进程，经 SSH 为本机执行文件操作 |
| `winc-watch` | 在文件所在的机器上监视目录（WSL 发行版内、远端主机上） |
| `winc-preview` | 图片、SVG、Markdown、PDF、Word 文档、表格预览 |
| `winc-typeset` | Markdown 预览的排版 |
| `winc-pty` | 终端仿真和伪终端的辅助进程 |
| `winc-config` | 配置和状态文件 |
| `winc-theme` | 界面配色、文件类型图标记号、尺寸常量与 VS Code 主题导入 |
| `winc-keymap` | 快捷键动作表、按键解析、预设与自定义绑定、VS Code 与 JetBrains 键位导入 |
| `winc-layout` | 窗口各区域几何布局、设置页分区与控件排版、对话框与浮层排版计算 |
| `winc-i18n` | 界面文案（Fluent 语言包） |
| `winc-version` | 产品版本号，取自 `VERSION` 文件 |
| `winc-app` | 应用本体：窗口、事件、各个界面（含 `app/agent` 与 `view/agent`） |
| `winc` | 经典编辑器可执行文件入口，调用 `winc-app` |
| `xtask` | 开发自动化：测试、基准、语法生成、图标与 macOS 打包 |

## 参与贡献

欢迎参与共建！为保持与上游良好协同，贡献请按修改范围分流：

- **Krabo 工作台、Bot Home、Agent 多后端、AI 审查体验与 Fork 构建**：
  请在本仓库（`https://github.com/iwho/krabo`）提交 Issue，或基于 **`main`** 分支提交 Pull Request（详见 [Krabo 工作流规范](docs/architecture/krabo-workflow.md)；Bot 派工须传 `--base main`）。提交前请确保通过 `fmt`、`clippy -D warnings`、`rustdoc -D warnings`、单元测试以及单文件 ≤ 1500 行限制。
- **Winc 编辑器本体能力与通用 Bug**（与 Krabo/Agent 无关的编辑、渲染、Git、终端、SSH、预览等）：
  欢迎优先向上游 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) 贡献（需遵守上游 [CONTRIBUTING.md](.github/CONTRIBUTING.md) 与 [CLA.md](.github/CLA.md)）；上游合入后会通过 `upstream/*` 分支审查同步回 `main`。

> 如只需使用不含 Agent 功能的纯净官方版 Winc，请访问上游官网 [winc.si](https://winc.si/zh-cn/downloads) 或 [DEEIX-AI/Winc Releases](https://github.com/DEEIX-AI/Winc/releases)。

## 许可证

本衍生项目遵循上游相同的 [GNU 通用公共许可证第 3 版](LICENSE)或（由你选择）任何更新的版本（`GPL-3.0-or-later`）；0.2.0 之前的历史代码以 Apache License 2.0 发布。版权与第三方组件声明详见 [NOTICE](NOTICE)。
