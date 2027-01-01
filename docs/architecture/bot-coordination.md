# Bot 与工作区会话双向联动方案

本文定义 Krabo（原 Winc ADE）中 **Bot 与工作区会话**的两种核心联动机制、安全边界以及
底层实现（对应 `crates/winc-ade-runtime/`、`crates/winc-app/` 与
`crates/winc-ade-app/`）。

## 1. 两种联动模式的定位对比

| 维度 | 模式 A：Bot 调起工作区会话（派工） | 模式 B：对话框 `@bot`（点名借力） |
| --- | --- | --- |
| **方向** | 常驻 Bot → 新建隔离 Worktree + Worker 会话 | 用户 → 当前工作区对话引入指定 Bot 角色 |
| **隔离性** | 独立 `git worktree` + 独立子会话，可并行执行 | 共享当前线程上下文，不新开进程/Worktree |
| **上下文** | 自包含 `--brief` 任务单，隔离防污染 | 临时注入目标 Bot 的 `SOUL.md` + 预算裁剪 `MEMORY.md` + `skills/` |
| **生命周期** | 异步长任务（跑完进 Inbox + 回报状态） | 同回合即时响应（评审、查规范、整理待办） |
| **适用场景** | 并行修 Bug、拆分子任务、后台批量改码 | 写代码/审 Diff 时随手 `@代码评审` / `@小秘书` |

## 2. 模式 A：Bot 调起工作区会话（Dispatch）

### 架构与流程

```text
Bot 会话 (阅读 skills/dispatch/SKILL.md)
  │
  ▼
winc-aded dispatch --repo <path> --branch <new> --base main --agent <backend> --from-bot <id> --brief "<task>"
  │  (回环 TCP + winc-aded.json 恒定时间 Bearer Token 鉴权)
  ▼
DaemonServer -> Engine::handle_command(RuntimeCommand::DispatchTask)
  1. 校验 repo / branch / brief，拒绝空参数或非法分支名
  2. 复用 winc-ade-runtime::worktree 创建（或复用）隔离 git worktree
  3. 登记项目与可见工作树，生成 DispatchRecord (status: Running)
  4. 启动 Worker 会话并立即发送自包含 brief
  5. 持久化到 ade-state.json（dispatches）并广播 TaskDispatched
  │
  ▼
Worker 回合结束 / 失败
  1. 先更新 DispatchRecord 状态与摘要（status / summary / updated_at）
  2. 先落盘一条持久化 InboxItem（TurnCompleted / TurnFailed，标注来源 Bot 与分支）
  3. 再发出 RuntimeEvent::DispatchUpdated + StateChanged
```

### 安全与可靠性设计（规避 Orca 已知问题）

- **默认单进程内嵌 IPC（无需额外守护进程）**：`krabo` 启动时默认在同进程内
  拉起回环 TCP 监听（`EmbeddedIpcHandle`）并写出 `winc-aded.json`，外部
  `krabo dispatch` / `winc-aded dispatch` 可直接连入；可通过
  `ade-state.json` 的 `ui.ipcEnabled`、底栏 `IPC` 开关或环境变量
  `WINC_ADE_IPC=0/1` 控制启停。若设置 `WINC_ADE_DAEMON=1` 且独立 `winc-aded`
  在线，则改为接入外部守护进程（支持关窗口后继续运行）。
  内嵌模式下忽略外部 `Shutdown` 命令，退出或关闭开关时仅清理归属本 PID 的
  `winc-aded.json`。
- **强制 Token 鉴权（规避 `#60680`）**：`winc-aded` 与内嵌监听对所有回环连接校验
  `winc-aded.json` 中的随机 Bearer Token（恒定时间比较），绝不在缺失 Token
  时退化信任环境变量。
- **Inbox 优先回流（规避 `#46661` / `#77279`）**：Worker 完成或失败时**先写
  入持久化 `InboxItem`**，即使发起派工的原 Bot 会话已被关闭，结果也不会丢
  失或卡死在未投递状态。
- **隔离 Worktree（规避 `#16226` / `#24173`）**：派工默认创建独立
  `git worktree` 并自动登记可见；Worker 改动集中在独立分支，便于在 `Review`
  岛审阅 Diff 后合并或清理。针对 Krabo 日常主干合入时显式传入 `--base main`，
  分支与上游同步规范见 [`docs/architecture/krabo-workflow.md`](krabo-workflow.md)。

### 自动下发的 Skill

`ensure_bot_home` 会在每个 Bot 的 `skills/dispatch/SKILL.md` 中自动同步派工
说明（通过 `.agents/skills` 与 `.claude/skills` Junction/符号链接暴露给各
CLI Agent），教会 Bot 何时用派工、参数格式及回报预期。

## 3. 模式 B：工作区对话框 `@bot`

### 机制

1. **补全入口**：`winc-app` 的 `ShellHost::bots()` 从外壳实时拉取 Bot 列表
   （名称、职责预览、由 `build_bot_context` 组装的上下文）。在输入框输入 `@`
   时，补全弹窗优先列出匹配的 Bot，其次是工作区文件。
2. **发送时解析（免维护脆性范围）**：在 `Panel::send()` 发送前扫描纯文本中的
   `@<bot_name>`（沿用邮箱边界规则，不误伤 `user@example.com`）：
   - 无论是自动补全还是手动输入/粘贴 `@Bot名`，均能精准命中；
   - 支持单轮同时 `@` 多个 Bot；
   - 将命中的 Bot 上下文包装进 `<mentioned_bots>...</mentioned_bots>` 并入
     `Command::Send.context`，**不修改用户可见消息气泡**；
   - 不新开进程、不新开 Worktree，零额外开销。
3. **无广播、无死循环（规避 `#55765` / `#62628`）**：只有显式 `@` 才触发角色
   注入，不做无目标广播，也不会触发自我 handoff 循环。

## 4. 关键代码入口

- 派工类型与协议：`crates/winc-ade-runtime/src/types.rs`（`DispatchRequest`、
  `DispatchRecord`、`DispatchStatus`、`RuntimeCommand::DispatchTask`）
- 编码与持久化：`crates/winc-ade-runtime/src/codec.rs`、`store.rs`
- 执行与回流：`crates/winc-ade-runtime/src/transport.rs`
- CLI 派工客户端：`crates/winc-ade-runtime/src/bin/winc-aded.rs` 与
  `crates/winc-ade/src/main.rs`（`dispatch` 子命令）
- Bot 派工 Skill：`crates/winc-ade-runtime/src/bot_home.rs`
  （`skills/dispatch/SKILL.md`）
- `@bot` 宿主接口与补全注入：`crates/winc-app/src/shell.rs`、
  `crates/winc-app/src/app/agent/composer.rs`、
  `crates/winc-app/src/app/agent/panel.rs`
- ADE 接线：`crates/winc-ade-app/src/lib.rs`
