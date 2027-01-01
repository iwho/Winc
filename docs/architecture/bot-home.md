# Bot Home 与内置记忆设计方案

本文记录 Krabo（原 Winc ADE）中以 **Bot 为一等公民**的独立控制目录（Bot Home）与纯 Rust
内置记忆引擎实现方案，以及相对 Orca Bot 和历史 `personal-harness` 的取舍。

## 1. 为什么采用 Bot 一等公民

早期 Winc 曾内置全局 `personal-harness` CLI 集成（`general/` + `personal/`
双层），存在两个心智与工程问题：

1. 用户需要同时理解「全局 `personal-harness`」和「Bot 目录」两套概念；
2. 不同角色（如「小秘书」「代码评审」「前端」）的规范、技巧与记忆容易混在一起。

将规则与记忆收编到 **Bot 实例**后，系统只剩一个核心抽象：每个 Bot 就是一个
独立、可读、可编辑的角色目录。传统 `personal-harness` 中最有价值的工程能力
（敏感信息预过滤、Token 预算裁剪、去重、相关性排序）已直接内化为纯 Rust
实现，不再依赖外部 CLI，也彻底移除了历史 `personal-harness` 代码与配置项。

## 2. 目录结构与文件归属

每个 Bot 默认拥有独立控制目录 `<ade_state_dir>/ade-bots/<sanitized_id>/`
（实现见 `crates/winc-ade-runtime/src/bot_home.rs`）：

```text
<ade_state_dir>/ade-bots/<bot-id>/
├── bot.json               # [托管] 元数据：id / name / agent / memoryEnabled / avatar / color / workingDir
├── AGENTS.md              # [托管] 通用 Agent 指令：身份、目录规范、记忆与外部目录说明
├── CLAUDE.md              # [托管] @AGENTS.md（供 Claude Code 自动导入，避免双份分叉）
├── SOUL.md                # [用户/Bot] 角色人格、职责与 `## Never` 安全边界
├── MEMORY.md              # [用户/Bot] 长期记忆索引（每行一条事实，最新在前）
├── memory/                # [用户/Bot] 主题详细笔记（memory/<topic>.md）
├── skills/                # [用户/Bot] 该角色专属 Skills 真实目录
├── .agents/skills -> ...  # [托管] Windows Junction / Unix symlink -> skills/
└── .claude/skills -> ...  # [托管] Windows Junction / Unix symlink -> skills/
```

两类文件的同步策略严格区分：

- **托管文件（`bot.json`、`AGENTS.md`、`CLAUDE.md`）**：由 `ensure_bot_home`
  幂等同步，仅在内容与磁盘不同時通过临时文件 + `sync_all` + rename 原子重写。
- **用户/Bot 资产（`SOUL.md`、`MEMORY.md`、`memory/`、`skills/`）**：仅在缺失时
  创建默认模板，**永不覆盖**用户或 Bot 自己的修改。
- **Skills 多端复用**：`skills/` 是唯一真实目录，`.agents/skills` 与
  `.claude/skills` 在 Windows 上使用无需管理员权限的 Directory Junction
  （`cmd /C mklink /J`，带 `CREATE_NO_WINDOW`），在 Unix 上使用 symlink；创建
  失败不阻塞启动。

## 3. Bot Home 与外部工作目录严格分离

`BotHomePaths` 明确区分两个路径：

- `home_dir`：永远位于 `<ade_state_dir>/ade-bots/<sanitized_id>/`，托管所有
  Bot 控制文件与记忆。
- `working_dir`：若 `BotRecord::workspace_dir` 已设置则指向外部目录（如 Git
  仓库），否则等同 `home_dir`。

当 Bot 绑定外部仓库时，**绝不向外部仓库写入 `bot.json`、`AGENTS.md`、
`CLAUDE.md` 或 `SOUL.md`**，避免覆盖仓库自身的原生指令文件；同时在首轮上下文
`## Bot Home` 小节中明确告知 Agent 两个目录的职责边界。

## 4. 纯 Rust 内置记忆引擎

核心接口均位于 `winc_ade_runtime::bot_home`：

- **`check_text_sensitive`**：fail-closed 密钥拦截（private key、OpenAI/Jev/
  GitHub/AWS/Slack/Google API key、JWT、Bearer Header、常见 secret 赋值）。
  报错只返回规则名，绝不回显密钥内容。
- **`append_bot_memory(home, fact, topic)`**：先做空白与敏感检查，再对规范化
  文本去重（忽略前导日期），以 `- YYYY-MM-DD <fact>` 置顶原子写入 `MEMORY.md`
  或 `memory/<topic>.md`。
- **`forget_bot_memory(home, needle)`**：直接从 `MEMORY.md` 删除匹配行并原子
  落盘。**以磁盘 Markdown 为唯一真相**，用户用编辑器删改立即永久生效。
- **`recall_bot_memory(home, query, max_items, max_tokens)`**：读取 `MEMORY.md`
  与 `memory/*.md`（最多 32 个文件，单文件上限 256 KiB），召回时再次执行
  敏感行拦截，按英文词 / 中文 bigram 与新近度排序并去重，严格受
  `DEFAULT_BOT_MEMORY_MAX_ITEMS`（12）和 `DEFAULT_BOT_MEMORY_MAX_TOKENS`（600）
  约束。
- **`build_bot_context(paths, fallback_system_prompt, query, memory_enabled)`**：
  组装 `SOUL.md`（缺省或为空时回退 `BotRecord::system_prompt`，上限 8000 字符）、
  外部目录边界提示（如有）、预算裁剪后的记忆（仅 `memory_enabled == true`）以及
  `skills/` 可用技能列表。

## 5. 上下文注入时机与 UI 接线

- 在 `winc-ade-app` 中，启动恢复、创建 Bot、编辑 Bot、打开主工作区及新建会话
  都会调用 `ensure_bot_workspace` 确保控制目录完整同步。
- 首轮上下文通过 `ShellAgentAction::OpenWorktree` / `NewSession` 的
  `system_prompt` 传入宿主 `winc-app`，经 `Command::Send.context` 作为独立前置
  上下文块发送（不修改用户可见消息气泡）。
- **仅新会话首轮注入**；第二轮及带历史记录的 resume 会话均不再重复发送，避免
  空闲重启后重复消耗 token。
- Bot 右键菜单提供「打开 Bot 目录」，直接调用系统文件管理器打开 `home_dir`。

## 6. 规避的 Orca 已知问题

参考 `stablyai/orca` 本机实现与社区 Issue，本方案主动规避了以下痛点：

| Orca 问题 | 本方案做法 |
| --- | --- |
| 指向已有 Git 仓库时覆盖仓库 `AGENTS.md` / `CLAUDE.md` | 严格分离 `home_dir` 与 `working_dir` |
| 与 Agent 原生记忆双轨冲突（#47515 / #72275） | 移除全局 `personal-harness`，统一以 Bot 目录为唯一真相 |
| 直接删行会被后台同步强行恢复、`· from:` 尾缀膨胀（#60946 / #74213） | 无隐藏事实库，磁盘 Markdown 删改即永久生效 |
| 空闲重启 / resume 重复发送完整 `SOUL.md` + `MEMORY.md`（#56018 / #61508） | 仅新会话首轮注入，带严格 Token 预算 |
| 多项目复用同一 Bot 时记忆串味（#70086） | 不同角色使用独立 Bot Home，并通过 `memory/<topic>.md` 分主题维护 |
| 记忆文件可能意外落盘密钥 | 写入与召回双端均执行 `check_text_sensitive` 拦截 |

## 7. 后续可选演进

- Bot 与工作区会话双向联动（`winc-aded dispatch` 派工与对话框 `@bot`）已单独
  沉淀于 [bot-coordination.md](bot-coordination.md)。
- 为 `append_bot_memory` / `forget_bot_memory` 提供轻量 CLI 子命令或会话内记忆
  查看/编辑面板。
- 支持可选的跨 Bot 共享基座目录（如 `ade-bots/_shared/`），按 Bot 开关决定是否
  继承通用规则与事实。
- 根据会话活跃项目或最近消息动态传 `query` 给 `build_bot_context`，实现按需
  话题召回。
