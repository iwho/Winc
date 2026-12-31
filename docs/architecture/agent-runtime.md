# Agent 运行时

## 职责边界

`winc-agent` 是与 UI 无关的 Agent 客户端。它启动并监督 Codex App Server 或 ACP
子进程，把后端协议转换成统一的 `Command`、`Event` 和 `Item`。会话页面、
草稿、布局、审批卡片和编辑器跳转属于 `winc-app`。OpenCode 由后端选择器通过
`Backend::OpenCode` 接入，进程监督层启动 `opencode acp` 并复用 ACP v1 映射。

## 关键路径

| 层 | 入口 |
| --- | --- |
| 公共协议 | `crates/winc-agent/src/lib.rs` |
| Codex 进程监督 | `crates/winc-agent/src/codex.rs` |
| Codex JSON-RPC 映射 | `crates/winc-agent/src/protocol.rs` |
| ACP 映射 | `crates/winc-agent/src/acp.rs` |
| 面板状态 | `crates/winc-app/src/app/agent/panel.rs` |
| Agent 事件 | `crates/winc-app/src/app/agent/events.rs` |
| 流式转录 | `crates/winc-app/src/app/agent/transcript.rs` |
| 编辑器上下文 | `crates/winc-app/src/app/agent/editor.rs` |
| 绘制 | `crates/winc-app/src/view/agent.rs` |

## 数据流

Windows 上 Codex 可执行文件按显式配置、PATH、已注册的 `OpenAI.Codex` 桌面应用包、
旧版 LocalAppData 缓存的顺序发现。桌面应用升级后可能留下旧缓存，不应优先于当前应用包。

```text
Panel::send
  → Command::Send / Command::Steer
  → AgentProvider
  → Codex App Server or ACP child process
  → Event batch
  → Panel event reducer
  → Conversation / Transcript
  → winc-app view
```

`Panel` 持有 `Box<dyn AgentProvider>`。每个会话有独立的 `Conversation` 和
`Transcript`。工具流式增量先在协议层合并和限长，再进入 UI 队列，避免每个
token 都产生一次界面更新。

## 输入与上下文

`Panel::send` 把正文和编辑器附件合成为一次 Agent 输入。图片保持原始 PNG
字节并编码成输入 URL。正文与附件总量受 `MAX_PROMPT` 限制。

`thread/tokenUsage/updated` 映射为 `Event::Tokens`。界面显示最新一次请求的
Token 数，并和模型上下文窗口比较；累计 Token 不用于进度条。

ACP 后端（例如 OpenCode）恢复历史会话时不会重发 `usage_update`。每轮结束时
`winc-app` 把 `{后端}:{会话}` 的用量与费用写进 `state.json` 的
`State::agent_usage`，打开会话时再恢复，避免重新打开后状态栏空白。

已发送的用户消息按排版后的行数折叠。上限由 `agent.userMessagePreviewLines` 控制，
默认 5 行。折叠只影响卡片布局，复制仍使用完整转录。

## 无响应检测与强制断开重试

活跃回合记录最近一次协议活动时间（排除等待审批或提问的阶段）。超过
`agent.stallTimeout`（默认 180 秒，设为 0 关闭静默检测）无新事件、停止请求超时
或失败、或后端连接长时间卡住时，状态栏切换为警告提示并提供「强制断开重连 /
断开重试」按钮，避免自动误杀正常长任务。

触发强制断开时会销毁当前后端子进程组、重置面板运行态并重新建立连接与恢复原会话：
卡死前若尚未产生任何模型输出或工具调用，重连并恢复会话后自动重新发送一次上一条
消息；若已产生部分输出，则仅将原消息回填到输入框供用户确认后再发送，避免重复
副作用。

## 差异追问

差异选区的「问 Agent」使用编辑区浮动输入条。提交时记录文件、行号和选中文本，
保持编辑焦点，并将问题放入当前本地 Codex 工作区的独立 FIFO。追问沿用 Agent
面板的转录和队列逻辑，与主会话分开运行。追问页可以返回最近发起追问的差异标签。

Codex 协议层用独立的临时线程承接追问，在线程和每轮执行中使用只读沙箱，关闭
权限升级。创建线程前读取有效配置并为该线程禁用已配置的 MCP 服务器和插件。
追问转录保留在当前窗口内，临时线程不会写入 Agent 的常规会话历史。

## 不变量

- 后端特定字段不能泄漏到 `winc-app` 的公共状态。
- 需要用户决定的变化必须先形成审批，不能因卡片更新而绕过。
- 工具输出和协议文本必须保留边界，防止单个通知无限增长。
- 会话归属根目录必须验证；恢复历史不能跨工作区。
- ADE 首次打开 Bot 通过带 `bot_id` 和角色上下文的 `NewSession` 创建，已有标签按保存的身份恢复。
  普通会话从所选项目的工作树中确定目录，不能沿用 Bot Home 的 UI 选择；启动恢复 Bot Home
  也必须路由回 Bot 入口。宿主按 `(workspace_root, owner_bot_id)` 独立停放 Bot 面板与普通工作区面板
  （`App::bot_agents` 与 `App::worktree_agents`），确保绑定同一代码库时 Tab、草稿与激活状态互不串扰；
  Bot 面板内点击新建会话经 `ShellHost::on_new_bot_session` 交回外壳组装角色上下文。后端连接与 ACP 请求使用目标目录。
- UI 裁剪转录只影响本地显示，不能假设它改变服务端模型上下文。
- 支持压缩的后端在当前会话用量超过 400,000 Token 或窗口的 90% 时，先压缩再发送
  下一轮消息。手动发送与队列发送都经由 `Panel::send_message`，并等待压缩回合完成。
  压缩失败会保留草稿或恢复队列项。手动压缩仍由 `actions.rs` 发起。

## 验证

```text
cargo test -p winc-agent
cargo test -p winc-app app::agent::
cargo test -p winc-agent --test app_server
```

真实 Codex 回合需要本机已登录账号，不作为普通单元测试前置条件。
