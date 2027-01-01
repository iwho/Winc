<p align="center">
  <img src="./crates/winc-app/assets/icon.svg" alt="winc" width="128" />
</p>

<h1 align="center">Winc Agent</h1>

<p align="center">
  AI 写代码优先、极致轻快的人机协同智能编辑器（基于 <a href="https://github.com/DEEIX-AI/Winc">DEEIX-AI/Winc</a>）。
</p>

<p align="center">
  <a href="./README.md">English</a> | 简体中文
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
  <a href="https://github.com/iwho/Winc/releases/latest"><img alt="下载 Winc Agent" src="./.github/assets/download-zh.svg" /></a>
</p>

## 致谢与项目背景

首先诚挚感谢开源项目 **[DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc)**（`GPL-3.0-or-later`）。Winc 用 Rust 与自研 CPU 渲染引擎打造了一个极少见的轻量级桌面编辑器——约 0.1 秒冷启动、打开百兆文件仅占约 35 MB 内存，每一次滚动、跳转与差异对比都即时跟手。

### 为什么要做这个分支？

上游 `DEEIX-AI/Winc` 的发展方向是专注纯粹、极速的通用编辑器，目前规划不在主线中支持内置 Agent 侧边栏。我们完全尊重上游的技术路线；但我们自己在实际研发中有明确的**原生 Agent 侧边栏**需求，因此将本仓库定位为一个长期维护的软分叉（Soft Fork）：`dev` 分支保持与 `upstream/dev` 纯净同步，`winc-agent` 作为长期主干持续同步上游全部性能与编辑能力改进，并独立演进 Agent 协同功能。

### 项目愿景：AI 写代码优先，但保留极速、清醒的人机协同

当下的软件开发正在转向 **AI-First（AI 写代码优先）** 的工作模式：

- **AI 负责主力编写**：日常编码越来越多地由人与 Coding Agent 对话协作完成；
- **人必须高效阅读与把关**：人依然需要高频地**阅读、理解、审查并精准修改 AI 产出的代码**。

然而现有的两类工具都存在明显断层：
- **纯终端 CLI Agent**（如 Codex CLI / Claude Code）：写代码很强，但读多文件代码、看并排词级 Diff、跳转定义/引用、预览 Mermaid/Markdown 文档、精准圈选上下文都比较痛苦；
- **重型 AI IDE**：动辄占用数 GB 内存、启动缓慢，塞满了面向传统手写代码的重型插件与弹窗。

**Winc Agent 的定位就是补齐这块空白**：以 AI 写代码优先，为顶级 Coding Agent 配上一套**毫秒级启动、几十 MB 内存的原生代码阅读、审查与人机协同工作台**。

## Winc Agent 与 Krabo 增量功能

在完整继承上游 Winc 极速编辑底座的基础上，本仓库现同时提供经典编辑器 Agent 侧边栏（`winc`）以及独立的 **Krabo** 桌面工作台（包名 `winc-ade`，主程序与 CLI 统一为 `krabo`）：

- **Krabo 浮动卡片工作台（`krabo`）**：原生 Rust + `cpui-render` 打造的 Orca 式浮动岛外壳（左导航 / 主对话 / 右侧审阅与工具分栏 + 底部 Git 状态栏 + 可选 `winc-aded` 本地守护进程），零 Electron / WebView 负担，直接挂载原生 `winc-agent` 面板、Diff 审阅与文件/搜索/Git 侧栏。
- **Bot 一等公民（Bot Home 与纯 Rust 内置记忆）**：每个 Bot 拥有独立控制目录 `<ade_state_dir>/ade-bots/<id>/`，包含托管文件（`bot.json`、`AGENTS.md`、`CLAUDE.md`、`skills/` 及 `.agents/skills` / `.claude/skills` Junction/符号链接）与用户/Bot 资产（`SOUL.md`、`MEMORY.md`、`memory/<topic>.md`）。外部项目目录（`working_dir`）严格隔离，绝不污染 Git 仓库；纯 Rust 内置记忆引擎提供敏感信息预过滤、去重、关键词/中文 bigram 召回与严格 Token 预算裁剪（已取代历史外置 `personal-harness` CLI）。
- **Bot 与工作树右栏职责隔离**：在 Krabo 中，右侧工具栏严格按当前上下文呈现——**Bot 上下文**只保留 **Bot 面板**（隐藏 Git 提交标签与底部 Git 面板），**工作树上下文**只保留 **Git 提交与底部 Git 面板**（隐藏 Bot 标签），避免跨概念混排。
- **原生零重壳 Agent 集成**：完全采用 Winc 原生 Rust + `cpui-render` CPU 渲染，关闭时不驻留后台子进程，守住原版约 0.1 秒冷启动与低内存占用优势。
- **协议中立的多后端协同**：
  - 原生支持 **Codex**（`codex app-server`）；
  - 基于 **ACP v1（Agent Client Protocol）** 原生接入 **Claude**（`claude-agent-acp`）、**Antigravity**（`agy acp`）与 **OpenCode**，支持跨工作树后端进程池复用。
- **多会话标签与 Git Worktree 隔离**：支持跨后端、跨工作树并行会话与即时草稿标签、无阻塞后台预热，以及独立 **Git Worktree** 隔离避免并行写入冲突。
- **面向代码审查的人机协同闭环**：
  - **流式 Markdown 排版**：支持语法高亮代码块、一键复制代码、表格与数学公式；
  - **细粒度权限与安全回退**：内置审批卡片（此次允许 / 会话授权 / 拒绝 / 取消）及按轮次 **Revert 检查点**，支持回退单轮改动；
  - **无缝代码阅读与审查**：点击回复中的文件引用可直接定位编辑区行号，或直接打开 Winc 原生 hunk 级 / 并排词级 **Git Diff**，同时自动保护编辑器中的未保存内容；
  - **完整会话工作流**：支持 **Plan / Review / Compact**、会话历史搜索/重命名/Fork、多文件与图片附件、`@` 项目文件索引补全以及 `/` 面板命令补全。

> 架构文档：[Bot Home 与内置记忆](docs/architecture/bot-home.md) · [ADE 运行时](docs/architecture/ade-runtime.md) · [ADE 界面架构](docs/architecture/ade-ui.md) · [Winc Agent 配置说明](crates/winc-agent/README.md)。

### 后续演进方向（Roadmap）

- **Diff / 代码行内批注直达 Agent**：在并排 Diff 或代码阅读时选中任意行写一句修改意见，直接作为上下文反馈给当前 Agent 局部重改；
- **本轮 AI 改动行高亮**：在编辑器行号槽直观标出 AI 本轮新增/修改的行，方便人快速聚焦审查重点；
- **更灵活的 ACP 配置**：支持在 `config.json` 中自定义任意 ACP Agent 命令与参数，以及完善 ACP 回合中实时引导（Steer）；
- **多窗格协同提醒**：结合角落通知与状态栏提醒，后台分屏需要审批或完成一轮任务时一键跳转。

### 与 Zed 及其他工具的区别

同样是 Rust 原生编辑器且支持 ACP，**Zed** 的目标是成为功能完备的现代 IDE（强调 LSP、调试器、插件生态与 GPU 渲染），而 **Winc Agent** 专注 **AI 写代码优先 + 极致轻量的人机代码阅读与审查**：纯 CPU 渲染零显卡依赖、约 0.1 秒冷启动与几十 MB 内存、内置 Mermaid/PDF/并排词级 Diff，并原生自带双分屏 Agent + Worktree 隔离且不绑定任何云端账号。

> 详细维度对比与选型参考见：[Winc Agent 与 Zed 及其他工具的对比](crates/winc-agent/COMPARISON.zh-CN.md)。

## 下载与安装

### 1. 预编译安装包

直接下载最新的 `agent-v0.4.4` 构建包，或前往
[GitHub Releases](https://github.com/iwho/Winc/releases/latest) 浏览全部文件：

| 平台 | 下载 |
| --- | --- |
| Windows x64（便携 ZIP） | [Winc-Agent-v0.4.4-windows-x64-portable.zip](https://github.com/iwho/Winc/releases/latest/download/Winc-Agent-v0.4.4-windows-x64-portable.zip) |
| macOS arm64 | [Winc-Agent-v0.4.4-macos-arm64.tar.gz](https://github.com/iwho/Winc/releases/latest/download/Winc-Agent-v0.4.4-macos-arm64.tar.gz) |
| Linux x64 | [Winc-Agent-v0.4.4-linux-x64.tar.gz](https://github.com/iwho/Winc/releases/latest/download/Winc-Agent-v0.4.4-linux-x64.tar.gz) |
| 校验文件 | [SHA256SUMS](https://github.com/iwho/Winc/releases/latest/download/SHA256SUMS) |

> [!NOTE]
> 为防止被不含 Agent 侧边栏的官方版覆盖，Fork 构建刻意关闭了指向 `winc.si` 的官方应用内自动更新（不注入官方更新通道与 Sparkle 密钥）。

### 2. 从源代码构建

需要 Rust `1.99.1`（根目录 `rust-toolchain.toml` 会自动选用）：

```bash
git clone -b winc-agent https://github.com/iwho/Winc.git
cd Winc
cargo build --locked --release -p winc -p winc-pty
cargo run --locked --release -p winc -- <路径>  # 省略路径可打开空窗口
cargo run --locked --release -p winc-ade         # 启动独立 Krabo 桌面工作台（默认运行 `krabo`）
```

编译产物 `winc` 与 `winc-pty` 都在 `target/release/`，请将两个可执行文件放在同一目录以便正常启用内置终端；Windows 上如需在 `target/release/` 独立运行带 ConPTY 的终端，可执行 `./release/windows/conpty.ps1 -Destination target/release`。

便携版可将设置和状态保存在 `winc.exe` 旁边的 `data` 目录中；没有该目录时保存在系统用户配置目录中。

### 3. 准备本机 Agent CLI

点击 Winc 底部状态栏的 Agent 图标打开侧边栏，在顶部下拉选择需要使用的后端：

| 后端 | Winc 启动命令 | 本机准备 |
| --- | --- | --- |
| Codex | `codex app-server` | 安装 Codex CLI 并运行 `codex login`（可在 `config.json` 中用 `agent.executable` 指定路径） |
| Claude | `claude-agent-acp` | 运行 `npm install -g @agentclientprotocol/claude-agent-acp`，按本机说明完成 Claude 凭据登录 |
| Antigravity | `agy acp` | 安装 Antigravity CLI，运行 `agy acp --login` 并确保 `agy` 在 `PATH` 中 |

---

## 继承自上游 Winc 的核心编辑底座

以下性能指标与基础能力均继承并同步自上游 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc)。

### 性能基线

| 指标 | 结果 |
| --- | --- |
| 冷启动到第一帧 | 95 ms |
| 打开 100 MB 文件时的内存占用 | 35 MB |
| 打开 3.9 GB、4100 万行的文件 | 154 ms |
| 按键到画面更新 | 1.0 ms |
| 滚动时每帧耗时 | 0.6 ms |

在 macOS 上测得，随硬件和系统负载略有不同。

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
| 远程 | SSH 远程：在 Linux、macOS 和 Windows 主机的目录中编辑、搜索、格式化、使用 Git 和终端；Windows 上可打开 WSL 发行版中的目录 |
| 插件 | 可扩展插件系统，支持自定义命令、主题、语言和语言服务器 |
| 界面 | 多套内置浅色和深色主题，支持用 JSON 文件自定义主题，完整的英文、简体中文和繁体中文界面 |
| 模块 | Git、终端、SSH 远程、LSP 和插件均可单独关闭；首次启动时在开始页设置外观、主题、语言和模块 |
| 更新 | Fork 版默认禁用上游官方更新通道，请通过本仓库 Releases 获取新版 |

触摸屏上可点按按钮和定位光标、双击选词、滑动滚动、拖动滚动条和分隔条，长按 500 毫秒打开右键菜单。Windows 上的标题栏和窗口边缘也支持触摸操作，吸附效果与鼠标一致。

图片、SVG 和 PDF 预览可按住 Ctrl（macOS 为 ⌘）滚动、双指捏合，或按 Ctrl/⌘ 加 `+`、`-`、`0` 缩放，鼠标所指的位置保持不动。放大后滚动或拖动查看，双击恢复适应窗口。

### 命令行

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

让 AI Agent 修改或排查代码时，从 [AGENTS.md](AGENTS.md) 和
[上下文检索地图](docs/architecture/context-map.md) 开始。定位命令只输出限定
数量的 `路径:行号`，定义优先，测试和生成代码排在最后。
边界检查会区分 Agent 自有代码、集成适配层、共享基础设施和跨 crate 修改。

界面由 Rust 编写，窗口用 `winit`，渲染由 [CPUI](https://github.com/DEEIX-AI/cpui) 的渲染层 `cpui-render` 在 CPU 上完成。代码按 crate 分层：

| crate | 职责 |
| --- | --- |
| `winc-ade` | **（Fork 增量）** 独立 Krabo 桌面端可执行入口（统一产出 `krabo` 主程序与 CLI） |
| `winc-ade-app` | **（Fork 增量）** Orca 式浮动卡片 ADE 外壳、Bot 管理界面、统一搜索与审阅/工具分栏 |
| `winc-ade-runtime` | **（Fork 增量）** 无界面 ADE 运行时：Bot Home 与纯 Rust 内置记忆引擎、`ade-state.json` 持久化、Worktree/Diff 与 `winc-aded` 守护进程 IPC |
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
| `winc-i18n` | 界面文案（Fluent 语言包） |
| `winc-version` | 产品版本号，取自 `VERSION` 文件 |
| `winc-app` | 应用本体：窗口、事件、各个界面（含 `app/agent` 与 `view/agent`） |
| `winc` | 可执行文件的入口，只调用 `winc-app` |
| `xtask` | 开发自动化：测试、基准、打包 |

## 参与贡献

欢迎对 **AI-First 人机协同编辑体验**感兴趣的同好加入共建！为保持与上游良好协同，贡献请按修改范围分流：

- **Agent 侧边栏、ACP 多后端、AI 审查体验与 Fork 构建**：
  请在本仓库（`iwho/Winc`）提交 Issue，或基于 **`winc-agent`** 分支提交 Pull Request。提交前请确保通过 `fmt`、`clippy -D warnings`、`rustdoc -D warnings`、单元测试以及单文件 ≤ 1500 行限制。
- **Winc 编辑器本体能力与通用 Bug**（与 Agent 无关的编辑、渲染、Git、终端、SSH、预览等）：
  欢迎优先向上游 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) 贡献（需遵守上游 [CONTRIBUTING.md](.github/CONTRIBUTING.md) 与 [CLA.md](.github/CLA.md)），上游合入后会经由 `dev` 定期同步到本分支。

> 如只需使用不含 Agent 侧边栏的纯净官方版 Winc，请访问上游官网 [winc.si](https://winc.si/zh-cn/downloads) 或 [DEEIX-AI/Winc Releases](https://github.com/DEEIX-AI/Winc/releases)。

## 许可证

本衍生项目遵循上游相同的 [GNU 通用公共许可证第 3 版](LICENSE)或（由你选择）任何更新的版本（`GPL-3.0-or-later`）；0.2.0 之前的历史代码以 Apache License 2.0 发布。版权与致谢声明详见 [NOTICE](NOTICE)。
