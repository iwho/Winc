//! 可替换主工作区外壳的薄门面接口。
//!
//! 经典编辑器仍通过 [`crate::run`] 启动；独立 ADE 外壳通过 [`crate::run_with_shell`]
//! 挂载实现了 [`ShellHost`] 的实例，复用 `winc-app` 的事件循环、窗口、OS 集成、无边框
//! 窗口控制按钮、IME 与独立基础设置窗口。

use std::path::PathBuf;

use cpui_render::{Color, Frame, Rect};
use winit::event::WindowEvent;
use winit::window::CursorIcon;

/// 启动自定义外壳时的最小进程身份与行为选项。
#[derive(Debug, Clone)]
pub struct ShellOptions {
    /// 窗口标题。
    pub title: String,
    /// Windows `AppUserModelID`；未指定时沿用默认 `winc` 标识。
    pub app_id: Option<String>,
    /// 单实例锁与通信管道隔离名；未指定时与默认 `winc` 共用。
    pub instance_name: Option<String>,
    /// 是否跳过经典编辑器的上次会话恢复与退出现场写回。
    pub skip_classic_restore: bool,
}

/// 宿主当前主题与缩放下的字体字号与基线度量（逻辑像素）。
#[derive(Debug, Clone, Copy)]
pub struct ShellFonts {
    /// 界面正文字号。
    pub ui: f32,
    /// 界面次要/小字字号。
    pub ui_small: f32,
    /// 等宽代码字号。
    pub code: f32,
    /// 界面字体上伸高度（正值）。
    pub ui_ascent: f32,
    /// 界面字体下伸高度（正值）。
    pub ui_descent: f32,
    /// 界面字体推荐行高。
    pub ui_line_height: f32,
    /// 界面字体大写字母高度。
    pub ui_cap_height: f32,
    /// 等宽字体行高。
    pub mono_line_height: f32,
}

impl Default for ShellFonts {
    fn default() -> Self {
        Self {
            ui: 13.0,
            ui_small: 11.5,
            code: 12.5,
            ui_ascent: 11.0,
            ui_descent: 3.0,
            ui_line_height: 18.0,
            ui_cap_height: 9.5,
            mono_line_height: 18.0,
        }
    }
}

impl ShellFonts {
    /// 计算在 `rect` 内垂直居中绘制 `size` 号界面文字的基线 y 坐标。
    #[must_use]
    pub fn ui_baseline(&self, rect: Rect, size: f32) -> f32 {
        let ratio = if self.ui > 0.0 { size / self.ui } else { 1.0 };
        let ascent = self.ui_ascent * ratio;
        let descent = self.ui_descent * ratio;
        (rect.y + (rect.h + ascent - descent) * 0.5).round()
    }
}

/// 宿主对外壳开放的最小剪贴板读写接口。
pub trait ShellClipboard {
    /// 读取剪贴板中的文本；为空或不可用时返回 `None`。
    fn get_text(&mut self) -> Option<String>;
    /// 将文本写入剪贴板。
    fn set_text(&mut self, text: String);
}

/// 宿主对外壳事件消费结果的判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventFlow {
    /// 外壳已处理，宿主不再重复响应。
    Handled,
    /// 交还宿主默认路径（如窗口关闭、IME、DPI 缩放等）。
    PassToHost,
}

/// 单个 CLI Agent 的一条额度窗口（如 5 小时或周额度）。
#[derive(Debug, Clone, PartialEq)]
pub struct ShellAgentQuotaWindow {
    /// 窗口时长（分钟）。
    pub minutes: u64,
    /// 剩余百分比（`0.0..=100.0`）。
    pub remaining: f64,
    /// 下次重置时刻（Unix 秒）。
    pub resets_at: Option<u64>,
}

/// 供外壳底部状态栏与浮窗展示的已连接 CLI Agent 额度快照。
#[derive(Debug, Clone, PartialEq)]
pub struct ShellAgentQuota {
    /// 客户端后端标识（`"codex"` / `"claude"` / `"antigravity"` / `"opencode"`）。
    pub backend_key: &'static str,
    /// 可选账号套餐名。
    pub tier: Option<String>,
    /// 该后端上报的额度窗口列表。
    pub windows: Vec<ShellAgentQuotaWindow>,
}

/// 供宿主 `@bot` 补全与本轮角色上下文注入使用的 Bot 摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellBotMention {
    /// Project and home for sessions owned by this Bot. Mentions never grant access.
    pub workspace_binding: Option<(PathBuf, PathBuf)>,
    /// Bot 唯一 ID。
    pub id: String,
    /// Bot 显示名称（用于 `@<name>` 匹配与补全）。
    pub name: String,
    /// 简短职责描述（展示在补全弹窗副标题）。
    pub description: String,
    /// 组装完成的 Bot 上下文（`SOUL.md` + 预算裁剪 `MEMORY.md` + `skills/`）。
    pub context: String,
}

/// 供外壳左侧导航栏只读展示的原生 `winc-agent` 会话摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellAgentSession {
    /// 所属 Bot ID，普通工作区会话为空。
    pub bot_id: Option<String>,
    /// 关联的派工记录 ID（外壳 `DispatchSession` 后台创建时写入）。
    pub dispatch_id: Option<String>,
    /// 会话所属工作树根目录。
    pub worktree: PathBuf,
    /// 客户端后端标识（`"codex"` / `"claude"` / `"antigravity"` / `"opencode"`）。
    pub backend_key: &'static str,
    /// 会话唯一 ID。
    pub id: String,
    /// 会话标题（可能为空）。
    pub title: String,
    /// 是否为当前前台唯一高亮会话。
    pub active: bool,
    /// 是否为其所属工作树面板内当前选中的标签（工作树停放时仍保持）。
    pub selected_in_worktree: bool,
    /// 是否正在运行。
    pub running: bool,
    /// 是否等待审批或用户输入。
    pub waiting: bool,
    /// 最近一轮是否失败或中断。
    pub failed: bool,
    /// 最近一轮失败的结构化稳定错误码（如 `quota_exceeded` / `auth_required`）。
    pub error_code: Option<String>,
    /// 额度耗尽时可安全展示的恢复时间提示（仅在 `quota_exceeded` 时填充）。
    pub retry_at: Option<String>,
    /// 最近一次实时任务成功结束的时刻，不含历史回放。
    pub completed_at: Option<std::time::Instant>,
    /// 创建/访问顺序号（越大越新）。
    pub order: u64,
}

/// 持久化后交由宿主在启动或切换工作树时恢复的原生 `winc-agent` 标签记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSavedTab {
    /// 所属 Bot ID，普通工作区会话为空。
    pub bot_id: Option<String>,
    /// 客户端后端标识（`"codex"` / `"claude"` / `"antigravity"` / `"opencode"`）。
    pub backend_key: String,
    /// 客户端真实会话 ID。
    pub session_id: String,
    /// 上次展示的标签标题。
    pub title: String,
    /// 是否为该工作树下的当前激活标签。
    pub active: bool,
    /// 全局单调顺序号。
    pub order: u64,
}

/// 外壳请求宿主挂载/控制原生 `winc-agent` 面板的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellAgentAction {
    /// 切换原生 `winc-agent` 面板到指定工作树与可选后端（保留各工作树停放的会话与草稿）。
    OpenWorktree {
        /// 工作树根目录。
        path: PathBuf,
        /// 可选后端标识（`"codex"` / `"claude"` / `"antigravity"` / `"opencode"`）。
        backend_key: Option<String>,
        /// 可选 Bot 系统/角色上下文（`SOUL.md` + 内置 `MEMORY.md` 召回 + Skills，仅在新会话首轮前置注入）。
        system_prompt: Option<String>,
    },
    /// 恢复指定工作树与归属作用域下已持久化的会话标签并自动连接恢复激活会话的历史记录。
    RestoreTabs {
        /// 所属 Bot ID；`None` 表示普通工作区 thread 面板。
        bot_id: Option<String>,
        /// 工作树根目录。
        path: PathBuf,
        /// 待恢复的会话标签列表。
        tabs: Vec<ShellSavedTab>,
    },
    /// 切换到指定工作树与归属作用域下的某个具体会话（按需切换后端）。
    OpenSession {
        /// 所属 Bot ID；`None` 表示普通工作区 thread 面板。
        bot_id: Option<String>,
        /// 工作树根目录。
        path: PathBuf,
        /// 客户端后端标识。
        backend_key: String,
        /// 会话 ID。
        session_id: String,
    },
    /// 关闭指定工作树与归属作用域下的某个会话标签。
    CloseSession {
        /// 所属 Bot ID；`None` 表示普通工作区 thread 面板。
        bot_id: Option<String>,
        /// 工作树根目录。
        path: PathBuf,
        /// 客户端后端标识。
        backend_key: String,
        /// 会话 ID。
        session_id: String,
    },
    /// 在指定工作树下使用指定客户端新建会话。
    NewSession {
        /// 新会话所属 Bot。
        bot_id: Option<String>,
        /// 新建前需要恢复的历史标签。
        restore: Vec<ShellSavedTab>,
        /// 工作树根目录。
        path: PathBuf,
        /// 客户端后端标识。
        backend_key: String,
        /// 可选 Bot 系统/角色上下文（`SOUL.md` + 内置 `MEMORY.md` 召回 + Skills，仅在新会话首轮前置注入）。
        system_prompt: Option<String>,
    },
    /// 后台在指定工作树下创建真实会话并自动发送派工提示词（不强行切换当前前台视图）。
    DispatchSession {
        /// 派工记录 ID（用于外壳追踪完成状态）。
        dispatch_id: String,
        /// 展示标题（如 `[bot-2] winc-ade`）。
        title: String,
        /// 新建前需要恢复的历史标签。
        restore: Vec<ShellSavedTab>,
        /// 目标工作树根目录。
        path: PathBuf,
        /// 客户端后端标识（`"codex"` / `"claude"` / `"antigravity"` / `"opencode"`）。
        backend_key: String,
        /// 派发任务说明（会话就绪后自动作为首轮输入发出）。
        brief: String,
        /// 可选模型 ID（透传至新会话并写入 `agent_session_preferences`）。
        model: Option<String>,
        /// 可选推理强度（透传至新会话并写入 `agent_session_preferences`）。
        effort: Option<String>,
        /// 可选权限模式（`"ask"` / `"auto"` / `"full"` / `"skip"`）。
        permissions: Option<String>,
    },
    /// 隐藏原生 `winc-agent` 面板（例如切换到收件箱视图时）。
    Hide,
    /// 将焦点移出原生 `winc-agent` 面板（例如点击左侧栏搜索框时）。
    Blur,
}

/// 宿主打开文件时的来源（用于外壳决定切换审阅区还是全屏编辑器）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellFileOpenSource {
    /// 来自主工作区（`winc-agent`）中的文件或 Diff 链接：打开审阅区并隐藏功能区。
    Agent,
    /// 来自右侧功能区（文件树 / 搜索 / Git 提交）：隐藏主工作区，右侧全屏展现完整编辑器。
    Tools,
    /// 来自外部入口（拖入文件、命令行 / 右键「打开方式」）：
    /// 归入临时项目工作区并进入纯编辑器模式，占据主工作区编辑。
    External,
}

/// 外壳请求宿主操作外部文件临时项目工作区的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellExternalAction {
    /// 激活已停放的外部文件临时项目编辑器（不新增文件）。
    Activate,
    /// 退出外部文件临时项目编辑器；`discard` 为 `true` 时关闭全部临时文件标签（未保存会弹提示）。
    Leave {
        /// 是否关闭并清空全部外部文件标签。
        discard: bool,
    },
    /// 关闭临时项目中的单个文件标签（未保存会弹提示）。
    CloseFile(PathBuf),
}

/// 外壳每帧上报给宿主的平台铬与交互元数据。
#[derive(Debug, Clone, Default)]
pub struct FrameMeta {
    /// 供 `declare_base` / [`Frame::base`] 使用的底色矩形。
    pub base_rects: Vec<(Rect, Color)>,
    /// 可拖动窗口的顶部标题栏矩形（Windows `WM_NCHITTEST` 等使用）。
    pub caption_drag_rect: Option<Rect>,
    /// 标题栏上不参与拖动的可点击区域（按钮、标签等）。
    pub caption_exclude_rects: Vec<Rect>,
    /// 当前聚焦输入框的 IME 候选窗锚点矩形。
    pub ime_cursor: Option<Rect>,
    /// 当前鼠标位置对应的光标样式。
    pub cursor_icon: Option<CursorIcon>,
    /// 宿主将原生 `winc-agent` 面板完整挂载绘制到的矩形（为空时隐藏）。
    pub agent_rect: Option<Rect>,
    /// Shell-owned Agent/editor switch, with pointer priority over mounted content.
    pub mode_switch_rect: Option<Rect>,
    /// 宿主将原生编辑器/审阅/预览面板挂载绘制到的矩形（为空时隐藏）。
    pub editor_rect: Option<Rect>,
    /// The mounted editor is in temporary Agent review mode.
    pub editor_review: bool,
    /// 宿主将经典 Winc 左侧功能栏（文件树 / 搜索 / Git）挂载绘制到的矩形（为空时隐藏）。
    pub tools_rect: Option<Rect>,
    /// Shell owns the tools body; host still draws and handles the shared header.
    pub tools_shell_content: bool,
    /// Host draws its native terminal below the shared tools header.
    pub tools_terminal_content: bool,
    /// Host draws its native workspace agent event stream below the shared tools header.
    pub tools_agent_content: bool,
    /// Active context is a Bot (standalone Agent tab opens the shell Bot panel instead of event stream).
    pub tools_bot_context: bool,
    /// 外壳底部状态栏中 Git 分支按钮的矩形（供原生分支选择器向上贴齐锚点）。
    pub git_branch_rect: Option<Rect>,
    /// 外壳底部状态栏中代理状态按钮的矩形（供原生菜单与悬停提示锚定）。
    pub proxy_status_rect: Option<Rect>,
    /// 外壳当前是否正在独占捕获指针拖动（如拖动分栏分隔条）；为 `true` 时跨过 `agent_rect` 也不移交事件。
    pub capturing_pointer: bool,
}

/// 供独立外壳底部状态栏展示的代理连接状态和客户端健康检查入口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellProxyStatus {
    /// 未配置托管代理，仍提供客户端健康入口。
    DefaultNetwork,
    /// SSH 动态隧道已就绪。
    Connected,
    /// SSH 动态隧道正在连接或重连。
    Connecting,
    /// SSH 动态隧道连接失败。
    Failed,
    /// SSH 动态隧道已启用但当前未启动/已断开。
    Stopped,
    /// 自定义代理或本地 HTTP 桥接已启用。
    Active,
}

/// 宿主当前打开文档的锁定（只读）状态，用于外壳底部状态栏展示锁定/解锁按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellEditorLock {
    /// 当前文档是否处于只读 / 锁定状态。
    pub locked: bool,
    /// 是否允许用户通过点击切换锁定 / 解锁（如纯 Diff 视图本身只读，不可解锁）。
    pub toggleable: bool,
}

/// 宿主当前仓库的 Git 分支与底部日志面板状态，供外壳底部状态栏展示与布局预留。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShellGitStatus {
    /// 当前分支名或分离头指针标签（如 `"main"` 或 `"(a1b2c3d)"`），无仓库或禁用 Git 时为 `None`。
    pub branch: Option<String>,
    /// 相对上游领先的提交数（> 0 时展示绿色 `↑N`）。
    pub ahead: u32,
    /// 相对上游落后的提交数（> 0 时展示蓝色 `↓N`）。
    pub behind: u32,
    /// 进行中的 Git 操作或分支任务后缀（如 `"拉取中"` / `"变基中"`）。
    pub activity: Option<String>,
    /// 状态栏分支选择器当前是否处于展开状态（高亮分支按钮）。
    pub branch_picker_open: bool,
    /// 是否允许显示底部 Git 日志面板开关按钮（Git 模块开启、有仓库且日志在面板模式）。
    pub panel_available: bool,
    /// 底部 Git 日志面板当前是否处于打开状态（按钮高亮）。
    pub panel_open: bool,
    /// 底部 Git 日志面板当前需要从左/中/右卡片底部裁切让出的高度（含 `ISLAND_GAP`；最大化或收起时为 `0.0`）。
    pub panel_cut: f32,
}

/// 外壳请求宿主切换右栏经典工具视图的目标标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellToolsView {
    /// 文件树视图。
    Files,
    /// 项目搜索视图。
    Search,
    /// Git 提交视图。
    Commit,
}

/// Open the retained native terminal, creating its first tab in the requested cwd.
#[derive(Debug, Default)]
pub struct ShellTerminalRequest {
    /// Initial cwd for the first native terminal tab.
    pub cwd: Option<PathBuf>,
}

/// 外壳在事件或绘制期间请求宿主代办的轻量动作（在回调结束后由 `App` 统一执行）。
#[derive(Debug, Default)]
pub struct HostActions {
    /// Focus the retained native terminal; use this cwd only for its first tab.
    pub open_terminal: Option<ShellTerminalRequest>,
    /// 请求切换右栏经典工具视图。
    pub switch_tools_view: Option<ShellToolsView>,
    /// 是否请求下一帧重绘。
    pub request_redraw: bool,
    /// 是否请求打开独立基础设置窗口（字体、主题、快捷键）。
    pub open_settings: bool,
    /// 是否请求打开系统目录选择面板（结果回调 [`ShellHost::on_folder_picked`]）。
    pub pick_folder: bool,
    /// 是否请求切换当前编辑/审阅区的锁定（只读）状态。
    pub toggle_editor_lock: bool,
    /// 是否请求展开/切换状态栏 Git 分支选择器（附带分支按钮矩形以便精确贴齐锚点）。
    pub toggle_git_branch_picker: Option<Rect>,
    /// 是否请求切换底部 Git 日志面板的显示与隐藏。
    pub toggle_git_panel: bool,
    /// 是否请求打开/关闭状态栏代理状态菜单（附带按钮矩形以便贴齐锚点）。
    pub toggle_proxy_menu: Option<Rect>,
    /// 请求宿主在编辑器或审阅区打开指定本地文件，并按来源设置初始读写状态与右栏模式。
    pub open_file: Option<(PathBuf, ShellFileOpenSource)>,
    /// 请求宿主操作外部文件临时项目工作区。
    pub external_action: Option<ShellExternalAction>,
    /// 请求宿主控制原生 `winc-agent` 面板。
    pub agent_action: Option<ShellAgentAction>,
    /// 请求宿主展示的轻量通知消息。
    pub notices: Vec<String>,
}

/// 宿主向外壳开放的最小能力集合（借用自 `App` 的独立字段，无重叠 `&mut App`）。
pub struct HostContext<'a> {
    /// 当前窗口逻辑像素尺寸（宽高）。
    pub viewport: (f32, f32),
    /// 系统缩放因子。
    pub scale_factor: f64,
    /// 顶栏左侧原生/桌面窗口控制按钮右边缘距窗口左边缘的宽度（逻辑像素）。
    pub controls_left_inset: f32,
    /// 顶栏右侧原生窗口控制按钮预留宽度（逻辑像素）。
    pub controls_right_inset: f32,
    /// 当前主题调色板引用。
    pub palette: &'a winc_theme::Palette,
    /// 当前界面/等宽字体字号与基线度量。
    pub fonts: ShellFonts,
    /// 按需读写的剪贴板接口。
    pub clipboard: &'a mut dyn ShellClipboard,
    /// 宿主当前已挂载与停放的原生 `winc-agent` 会话摘要列表（只读）。
    pub agent_sessions: &'a [ShellAgentSession],
    /// 用户配置的 Agent 客户端显示顺序（键名切片，空切片表示默认顺序）。
    pub agent_client_order: &'a [String],
    /// 宿主当前已连接后端上报的账号额度窗口列表（只读）。
    pub agent_quotas: &'a [ShellAgentQuota],
    /// 宿主当前编辑/审阅区的锁定状态（无打开文档或未显示编辑/审阅区时为 `None`）。
    pub editor_lock: Option<ShellEditorLock>,
    /// 宿主当前仓库的 Git 分支与底部日志面板状态。
    pub git: ShellGitStatus,
    /// 宿主当前代理连接状态（未启用受管/自定义代理或桥接时为 `None`）。
    pub proxy: Option<ShellProxyStatus>,
    /// 回调结束后由宿主执行的轻量动作集合。
    pub actions: &'a mut HostActions,
}

/// 反转控制外壳协议。
pub trait ShellHost {
    /// 用户点击右栏顶栏 `Bot` 子标签时通知外壳切入 Bot 子面板。
    fn on_bot_tab_clicked(&mut self, _ctx: &mut HostContext<'_>) {}

    /// Select a native segment in the shared tools header.
    fn on_tools_tab_clicked(&mut self, _ctx: &mut HostContext<'_>, _view: ShellToolsView) {}
    /// Collapse the shared tools island, including shell supplied content.
    fn on_tools_collapsed(&mut self, _ctx: &mut HostContext<'_>) {}
    /// Route the native terminal shortcut through the shell sidebar mode.
    fn on_terminal_toggled(&mut self, _ctx: &mut HostContext<'_>) {}
    /// Create a new Bot session tab with the requested backend from inside the mounted Bot panel.
    fn on_new_bot_session(
        &mut self,
        _ctx: &mut HostContext<'_>,
        _bot_id: String,
        _backend_key: String,
    ) {
    }

    /// 窗口首次就绪后的回调。
    fn on_resumed(&mut self, _ctx: &mut HostContext<'_>) {}
    /// 消费 `UserEvent::ShellWake` 对应的异步事件批次。
    fn on_wake(&mut self, _ctx: &mut HostContext<'_>) {}
    /// 拦截并处理窗口输入事件。
    fn on_window_event(&mut self, _ctx: &mut HostContext<'_>, _event: &WindowEvent) -> EventFlow {
        EventFlow::PassToHost
    }
    /// 系统目录选择面板返回结果。
    fn on_folder_picked(&mut self, _ctx: &mut HostContext<'_>, _path: Option<PathBuf>) {}
    /// 宿主打开文件/Diff 时通知外壳切换右栏审阅区或全屏编辑器。
    fn on_file_opened(&mut self, _ctx: &mut HostContext<'_>, _source: ShellFileOpenSource) {}
    /// 宿主从外部入口打开了文件（拖入文件、命令行 / 右键「打开方式」）。
    fn on_external_files_opened(&mut self, _ctx: &mut HostContext<'_>, _paths: &[PathBuf]) {}
    /// 宿主中的外部文件标签集合发生变化（如关闭了其中某个标签）。
    fn on_external_files_synced(&mut self, _ctx: &mut HostContext<'_>, _paths: &[PathBuf]) {}
    /// 宿主关闭最后一个已打开文件标签时通知外壳自动收起审阅区/编辑器。
    fn on_review_empty(&mut self, _ctx: &mut HostContext<'_>) {}
    /// 指针离开外壳区域（滑入原生挂载面板且未处于拖拽捕获中）时清除悬停状态。
    fn on_pointer_leave(&mut self) {}
    /// 返回当前帧的底色矩形、拖动区、IME 光标与鼠标指针形状。
    fn frame_meta(&self, _viewport: (f32, f32)) -> FrameMeta {
        FrameMeta::default()
    }
    /// 在宿主清屏/底色声明后绘制外壳主内容区；平台窗口按钮与 Linux 边框仍由宿主绘制。
    fn draw(&mut self, _ctx: &mut HostContext<'_>, _frame: &mut Frame<'_>, _bounds: Rect) {}
    /// 在所有原生挂载面板绘制完成后叠加外壳顶层浮窗（如底部额度详情浮窗）。
    fn draw_overlay(&mut self, _ctx: &mut HostContext<'_>, _frame: &mut Frame<'_>, _bounds: Rect) {}

    /// Whether visible shell content needs animation frames.
    fn animating(&self) -> bool {
        false
    }
    /// 返回可供工作区输入框 `@bot` 补全与临时角色注入的 Bot 列表。
    fn bot_mentions(&self) -> Vec<ShellBotMention> {
        Vec::new()
    }
    /// 进程退出前保存外壳状态。
    fn on_exit(&mut self) {}
}

/// 构建主窗口外壳实例的工厂函数。
pub type ShellFactory = Box<dyn FnOnce(ShellWake) -> Box<dyn ShellHost>>;

/// 跨线程唤醒事件循环的轻量句柄（线程安全、可克隆）。
#[derive(Clone)]
pub struct ShellWake {
    proxy: crate::winc::WindowProxy,
}

impl ShellWake {
    pub(crate) fn new(proxy: crate::winc::WindowProxy) -> Self {
        Self { proxy }
    }

    /// 发送 `UserEvent::ShellWake`，唤醒界面线程调用 [`ShellHost::on_wake`]。
    pub fn wake(&self) {
        let _ = self.proxy.send_event(crate::app::UserEvent::ShellWake);
    }
}

#[cfg(test)]
mod tests {
    use super::HostActions;

    #[test]
    fn host_actions_default_open_file_is_none() {
        assert!(HostActions::default().open_file.is_none());
    }
}
