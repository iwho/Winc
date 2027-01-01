# 上下文检索地图

这是跨模块任务的入口。先定位，再读取；不要为了“了解项目”从头读取整个
crate。单模块任务直接按路径进入对应文档。

## 分层

```text
winc
  └─ winc-app
      ├─ winc-agent
      ├─ winc-editor → winc-core
      ├─ winc-search → winc-core + winc-backend
      ├─ winc-syntax → winc-core
      └─ winc-preview + winc-typeset
```

`winc-core` 是无 IO、无线程的文本内核。`winc-editor` 管理文档和编辑命令但不
绘制。`winc-app` 负责窗口、事件和视图。`winc-agent` 只处理与 UI 无关的 Agent
协议和进程。

## 快速路由

| 要查的概念 | 首选入口 | 测试或补充 |
| --- | --- | --- |
| 打开文件、保存、编码 | `crates/winc-editor/src/document.rs`、`crates/winc-editor/src/document/disk.rs` | `crates/winc-editor/src/document/tests.rs` |
| 光标、选区、撤销 | `crates/winc-core/src` | `crates/winc-editor/src/editing` |
| 编辑命令 | `crates/winc-editor/src/editing/command.rs` | 同目录测试 |
| 项目搜索 | `crates/winc-editor/src/workspace/project_search.rs` | `crates/winc-search/src` |
| 文件选择器与项目索引 | `crates/winc-editor/src/workspace/picker.rs` | `crates/winc-app/src/app/workspace` |
| ADE Bot 代码库绑定 | `winc-ade-app` 的 `workspace_dir` 决定会话工作目录，未绑定时使用 Bot Home。人设、记忆由 `winc-ade-runtime/src/bot_home.rs` 加载。支持附加目录的 ACP 客户端在新建会话时接收 Home。Codex 仅在绑定目录匹配的 Bot 工作区写入模式下追加 Home 写权限。 | `crates/winc-agent/src/protocol/tests.rs` |
| Agent 顶部的工作区 / Git worktree 切换 | `crates/winc-app/src/app/workspace/worktree.rs`、`crates/winc-app/src/view/agent/workspaces.rs` | `crates/winc-app/src/app/snapshot/workspace/worktrees.rs` |
| 实验工作区的来源、合回、丢弃 | `crates/winc-editor/src/git/worktree/experiment.rs`、`crates/winc-app/src/app/git/experiment.rs` | `crates/winc-editor/src/git/worktree/tests.rs`、`crates/winc-app/src/app/snapshot/workspace/worktrees.rs` |
| 文件树下方的已打开项目与跨窗口切换 | `crates/winc-app/src/app/workspace/project_windows.rs`、`crates/winc-app/src/winc.rs` | `crates/winc-app/src/app/snapshot/windows.rs` |
| 复制文件为提示词 | `crates/winc-editor/src/workspace/prompt.rs` | `crates/winc-app/src/app/workspace/copy_prompt.rs` |
| Agent 会话与草稿 | `crates/winc-app/src/app/agent/panel.rs` | `crates/winc-app/src/app/agent/tests` |
| 差异选区的 Agent 追问 | `crates/winc-app/src/app/agent/follow_up.rs` | `crates/winc-agent/src/protocol.rs` |
| Agent 消息中的 Markdown 表格 | `crates/winc-app/src/view/agent/markdown/flow.rs` | `crates/winc-typeset/src/table.rs` |
| Agent 事件处理 | `crates/winc-app/src/app/agent/events.rs` | `crates/winc-app/src/app/agent/tests` |
| Agent 协议类型 | `crates/winc-agent/src/lib.rs` | `crates/winc-agent/src/protocol/tests.rs` |
| Codex JSON-RPC | `crates/winc-agent/src/protocol.rs` | `crates/winc-agent/tests/app_server.rs` |
| Codex 子进程 | `crates/winc-agent/src/codex.rs` | `crates/winc-agent/tests/app_server.rs` |
| ACP 后端 | `crates/winc-agent/src/acp.rs` | `crates/winc-agent/src/acp_tests.rs` |
| Agent 宠物（`agent.showPet`） | `crates/winc-app/src/app/agent/pet.rs`、`crates/winc-app/src/view/agent/pet.rs` | `crates/winc-config/src/config/fields.rs` |
| Agent 绘制 | `crates/winc-app/src/view/agent.rs` | `crates/winc-app/src/app/snapshot/agent.rs` |
| 语法语言识别 | `crates/winc-syntax/src/lang.rs` | `crates/winc-syntax/languages` |
| 语法运行时 | `crates/winc-syntax/src/lexer.rs` | `crates/winc-syntax/src/tests.rs` |
| 语法编译 | `xtask/src/syntax.rs` | `crates/winc-syntax/languages/README.md` |
| 配置字段 | `crates/winc-config/src/config/fields.rs` | `crates/winc-config/src/config/tests.rs` |
| 多语言文案 | `crates/winc-i18n/locales` | `crates/winc-i18n/src` |

需要展开单一子系统时，只读取对应页面：

- Agent 进程、协议、会话和审批：`docs/architecture/agent-runtime.md`
- 文档、编辑、搜索和提示词数据流：`docs/architecture/editor-data-flow.md`
- 语言定义、元数据生成和高亮运行时：`docs/architecture/syntax-pipeline.md`

Agent 的工作区标签优先使用按根目录保存的自定义名称（`winc-config::State` 的
`workspace_tab_names`）。留空重命名输入可恢复工作区的默认显示名。

Agent 会话的 token 用量和费用按 `{后端}:{会话}` 保存在 `State::agent_usage`，
用于恢复历史会话后的状态栏（ACP 后端恢复时不会重发 `usage_update`）。

## 先用定位器

```text
cargo xtask locate <符号或正则> --area agent
cargo xtask locate 'save_as|SaveAs' --area editor
cargo xtask locate tokenUsage --area agent --docs
```

结果格式为 `相对路径:行号: [分类] 源码行`。定义排在普通调用之前，测试和生成
代码排在最后。输出达到上限时会提示使用更具体的查询。

## Agent 改动边界

```text
cargo xtask boundary --scope agent --strict
cargo xtask boundary --scope agent --base origin/winc-agent
```

不传 `--base` 时检查 `HEAD` 之后的已暂存、未暂存和未跟踪文件。`owned` 是
Agent 自有代码；`adapter` 是 `winc-app`、配置和 i18n 的必要接入点；`shared`
是文档、构建和 CI；其他 crate 属于跨模块修改。默认允许 `owned` 和 `shared`，
适配层给出警告，跨模块修改失败。`--strict` 同时禁止未显式允许的适配层修改。

## 常用变更路径

ADE 右栏原生终端的跨 crate 接入见 `docs/architecture/ade-right-terminal.md`。

### Agent 输入到模型

1. `crates/winc-app/src/app/agent/panel.rs` 汇总正文、附件和图片。
2. `crates/winc-agent/src/lib.rs` 定义 `Command::Send`、`Command::Steer` 和事件。
3. `crates/winc-agent/src/codex.rs` 管理 App Server 进程。
4. `crates/winc-agent/src/protocol.rs` 把命令和通知映射为统一协议。
5. `crates/winc-app/src/app/agent/events.rs` 更新会话、转录和 Token 用量。

### 编辑器文本修改

1. `crates/winc-app/src/app` 产生编辑动作。
2. `crates/winc-editor/src/editing/command.rs` 修改 `Document`。
3. `winc-core` 维护字符位置、选区和撤销历史。
4. `Document::revision` 改变，依赖内容的缓存失效。
5. `crates/winc-app/src/view/editor` 只读取文档状态并绘制。

### 语言高亮

1. `crates/winc-syntax/languages` 保存声明式语言规则。
2. `cargo xtask syntax` 生成规则数据和语言元数据。
3. `crates/winc-syntax/src/lexer.rs` 按行产生 token。
4. `crates/winc-app/src/view` 用主题把 token 类别转换为颜色。

不要把生成产物当成源文件修改。详细约束见
`docs/architecture/syntax-pipeline.md`。

### ADE 主工作区模式切换

`winc-ade-app` 统一绘制并处理 Agent 与完整编辑器之间的切换按钮，审阅、预览和
Diff 共用编辑器标题栏上的返回入口。按钮复用审阅标题行并将实际点击矩形加入标题栏
拖拽排除区。切换通过 `RightPaneMode` 更新 Agent 和编辑器的挂载区域，保留宿主中的
会话、文档和预览状态。完整编辑器中的右栏点击只更新右栏显隐和所属上下文的标签，
返回 Agent 时继续使用对应的 Bot 或工作树标签。

跨 crate 接入限于 `winc-app` 的窗口壳适配层。 `FrameMeta::mode_switch_rect`
供宿主转发标题栏鼠标事件和预留 Agent 会话标签空间。宿主根据
`FrameMeta::editor_review` 管理临时全局只读锁，离开审阅时恢复此前的全局锁设置，
各文档的显式锁独立保留。经典 Winc 的标题栏分屏动作仍由
Agent 面板处理。

## 高噪声文件

- `crates/winc-syntax/src/lang/generated.rs`
- `crates/winc-syntax/src/lang/generated`
- `crates/winc-syntax/languages/tests` 下的 `.tokens` 快照
- `target`
- `Cargo.lock` 的完整内容
- `crates/winc-app/src/app/snapshot` 中与当前任务无关的测试

## 验证

单 crate 修改优先使用 `cargo test -p <crate> <过滤器>`。跨 crate 修改再运行
全 workspace 测试。修改架构地图、模块文档或 `AGENTS.md` 后运行：

```text
cargo xtask docs --check
```

## ADE Bot 维护

同步设置由 `winc-ade-app` 的 BotSyncModal 编辑，随 UiPreferences 经
`winc-ade-runtime/src/store.rs` 持久化。旧配置默认手动，容量和清理关闭。
`transport.rs` 在调度轮询中检查本地日期、忙闲及维护租约，手动请求使用
RunScheduleNow 的保留 ID `@memory`。各 Bot 的后端只应提交候选索引。
`maintenance.rs` 校验后替换 MEMORY.md。恢复时从 memory-history 中按日期和
Unix 秒选择原文，核对差异后复制回 MEMORY.md。主题文件保持原样。

共享目录通过独占创建租约协调，Git 设备在同步后可看到租约和当日完成标记。
租约有效期 15 分钟。离线、同步延迟或长任务可能导致重复执行。
清理只在本地进行，手动操作需二次确认，自动清理由单独开关授权。
同步设置中的「自动维护」按当前 Bot 显示上次梳理和清理的本地时间及结果。
预览按候选文件大小估算可释放字节数。手动确认和每日清理共用
`.runtime/last-cleanup`，每日去重仍使用独立的 `.runtime/cleanup`。

关闭记忆或排除的 Bot 不参与自动及手动清理。梳理不创建普通调度游标。
准备失败时释放本次自动租约，通过 ScheduleRunUpdated 和历史记录向面板
展示可重试错误。Git 自动提交使用独立索引，仅取消跟踪已识别的日志和临时输出。

### ADE Bots 交付

- 架构师用 plan 提交方案，确认后查收实施 task。派工指定 --from-bot 和 --base 本地目标分支（Krabo 日常主干显式 --base main，分支与同步规范见 docs/architecture/krabo-workflow.md）。派工完成后，发起架构师核对 worktree、branch、完整提交与测试。文档和静态资源可由同一 Bot 给自己建 task 自审。代码改动给不同的独立审查 Bot 建 review。均须指定派工 worktree 与 branch，审查通过用 done --verdict pass，备注文件写 JSON，sha 为完整提交，risk 为 low/medium/high/unknown，build 和 tests 为 true，evidence 写审查与测试依据。回执只生成 merge 提案。中高风险和超范围变更必须由不同 Bot 独立审查，桌面人工授权 Cargo 验收并确认合入。
- 桌面 on_wake / on_resumed 刷新快照后串行扫描。开启低风险自动合入时，项目根目录必须已登记且与派工架构师的 workspace_dir 完全一致。只给可信仓库配置此关联，保护好本机 Git 配置、项目登记、Bot 绑定和 ade-delivery.json，禁止 Worker 写入这些信任数据。
- 无点击路径要求已完成派工、非空会话、对应审查回执与开放提案完全匹配。检查 Git 登记、共同 git common-dir、两端分支和干净状态。以目标缓存 SHA（如有）和锁内 HEAD 为基线，源必须保持验收 SHA。仅允许新增或修改最多八个普通非执行 UTF-8 文件，每个最多 256 KiB，路径仅允许 ASCII 字母、数字、点、下划线和连字符，不允许隐藏路径。脚本、符号链接、二进制、删除和改名均转人工。
- 自审范围包括 README.md、docs/ 下的 .md、locales/ 或 crates/winc-i18n/locales/ 下的简单 Fluent 键值翻译，以及 styles/ 或 assets/styles/ 下的 CSS 类样式（十六进制颜色和有限像素尺寸）。非 Markdown 累计增删最多 60 行，每行最多 240 字节。表达式、外部引用、敏感权限文案等超出范围。
- 自动验收代码须先完成派工，再由架构师给自己建 task，独立 Bot 完成架构师发起的 review。两单同工作树和源分支，均 done --verdict pass。两份 JSON 备注都写 dispatch、session、sha、target、base，分别为派工 ID、Worker 会话 ID、源完整 SHA、目标分支、目标完整 SHA。架构师单额外写 accepted 为 true 和非空 validation（可信验证记录），独立单在原审查字段外写 acceptance 指向该 task ID。先完成架构师单再完成 review，避免缺证进入人工处理。桌面只核对本地记录及静态差异，不执行备注中的命令，也不证明外部测试确实执行过。必须隔离保护 Bot 回执与派工状态，不能让 Worker 代写。
- 双回执最多三个文件。Rust 限 src/layout.rs、src/view/layout.rs、src/view/spacing.rs 的局部布局数字赋值调整，以及 tests/ 下 layout、math、spacing、format、render、ui 的 .rs 文件新增简单无参数 test_ 测试和整数 assert_eq! 断言。按实际增删行判定，low 标签不能放行构建、权限、协议、进程调用等变更。缺证、基线变化或超范围时显示待人工决策。
- 后台检查 Git 对象、文件模式和 diff --check，按完整 SHA 仅快进，合入后强制静态复测，复核工作树与提交。不会运行 Cargo、项目测试或 Git 钩子。自动推送默认关闭，显式开启才在复测通过后推送该 SHA 到 origin。执行前持久化中断标记，失败留在总览并尝试创建跟进任务，重启不自动重试。人工重试前核对工作树及代码可信性，桌面人工验收和复测可执行 Cargo。
