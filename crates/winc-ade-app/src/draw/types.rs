//! `draw` 模块共享的视图状态与绘制输出类型。

use super::*;

/// Bot 右边栏绘制所需的只读视图状态。
pub struct BotPanelState<'a> {
    pub(crate) tree: &'a crate::home_tree::HomeTree,
    /// Definitions for the selected Bot.
    pub schedules: &'a [ScheduleRecord],
    /// Runtime snapshot execution cursors, indexed by Bot and schedule ID.
    pub schedule_runs: &'a BTreeMap<String, ScheduleRunState>,
    /// 当前面板查看的 Bot ID。
    pub active_bot_id: Option<&'a str>,
    /// 当前面板查看的 Bot 显示名。
    pub active_bot_name: Option<&'a str>,
    /// 当前激活页签（`Items` / `Chats` / `Files` / `Schedules`）。
    pub tab: BotPanelTab,
    /// 当前纵向滚动偏移。
    pub scroll: f32,
    /// One-shot detail record to bring into view.
    pub focus: Option<&'a str>,
    /// 是否展开「已完成」分组。
    pub show_done: bool,
    /// 某条任务单当前展开的内联操作。
    pub inline_action: Option<&'a crate::BotItemInlineAction>,
    /// 过滤分组后的任务单引用。
    pub items: crate::BotItemGroups<'a>,
    /// 当前 Bot 的会话引用列表。
    pub sessions: Vec<&'a ShellAgentSession>,
    /// 当前 Bot 的派工记录引用列表（已按更新时间降序排列）。
    pub dispatches: Vec<&'a DispatchRecord>,
    /// 全部未完成任务单数量（用于底部状态栏 `Bot` 开关徽章）。
    pub total_open_items: usize,
    /// 当前 Bot 的可预览文件清单缓存。
    pub files: &'a [crate::BotHomeFileEntry],
    /// 当前打开的文件只读预览。
    pub file_preview: Option<&'a crate::BotFilePreview>,
}

/// 左侧 `Bots` 分区下的单个 Bot 项（阶段 II 先为本地占位与折叠结构，阶段 III 接入 Bot 运行时）。
#[derive(Debug, Clone)]
pub struct BotEntry {
    /// Whether this Bot has a separate project workspace.
    pub has_repository: bool,
    /// 稳定 Bot ID。
    pub id: String,
    /// 显示名（如 `小秘书`）。
    pub name: String,
    /// 可选预设头像标识（`None` 时默认显示名称首字）。
    pub avatar: Option<String>,
    /// 可选背景色槽位下标（对应主题调色板 `badges`）。
    pub color: Option<u8>,
    /// 最近消息预览文本。
    pub preview: String,
    /// 默认使用的客户端后端。
    pub backend: Backend,
    /// 是否收起该 Bot 下的子会话列表。
    pub collapsed: bool,
}

/// 「新建 / 编辑 Bot」模态弹窗的只读视图状态。
pub struct BotModalState<'a> {
    /// 是否处于编辑（重命名/修改）模式。
    pub editing: bool,
    /// Bot 名称输入框。
    pub name: &'a TextField,
    /// 当前选中的预设头像标识（`None` 表示首字）。
    pub avatar: Option<&'a str>,
    /// 当前选中的背景色槽位下标（对应主题调色板 `badges`）。
    pub color: Option<u8>,
    /// 默认客户端后端。
    pub backend: Backend,
    /// 可选系统提示词输入框。
    pub prompt: &'a TextField,
    /// 可选工作目录（未设置时默认使用独立 `ade-bots/<id>` 目录）。
    pub workspace_dir: Option<&'a PathBuf>,
    /// 是否启用该 Bot 的内置记忆（`MEMORY.md` / `memory/*.md` 召回）。
    pub memory_enabled: bool,
}

/// Bot 卡片右键上下文菜单的只读视图状态。
pub struct BotMenuState<'a> {
    /// 目标 Bot ID。
    pub bot_id: &'a str,
    /// 触发时的逻辑像素坐标。
    pub pos: (f32, f32),
}

/// 待确认移除的 Worktree 状态。
#[derive(Debug, Clone)]
pub struct PendingWorktreeRemoval {
    /// 仓库主目录。
    pub repo: PathBuf,
    /// 待移除的工作树路径。
    pub path: PathBuf,
    /// 移除前检查摘要（异步返回后填充）。
    pub check: Option<WorktreeCheckSummary>,
}

/// 判断两个工作区路径是否指向同一目录（兼容 Windows 大小写与斜杠差异）。
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    winc_ade_runtime::maintenance::same_workspace(a, b)
}

/// Bot 同步配置弹窗的只读视图状态。
pub struct BotSyncModalState<'a> {
    /// Maintenance settings.
    pub buttons: Vec<String>,
    /// 仓库地址输入框。
    pub url: &'a TextField,
    /// 草稿目录，None 表示默认目录。
    pub root: Option<&'a Path>,
    /// 是否自动拉取并推送。
    pub auto_sync: bool,
    /// 当前状态或校验错误。
    pub status: Option<&'a str>,
    /// 是否正在后台同步。
    pub in_flight: bool,
    /// 已保存配置的同步策略说明（与草稿无关）。
    pub policy: String,
    /// 进行状态：同步中 / 完成 / 失败 / 尚未同步。
    pub phase: String,
    /// 上次成功同步或扫描时间的说明。
    pub last_success: String,
    /// 手动刷新按钮文字。
    pub refresh_label: &'static str,
}

/// 绘制一帧所需的只读视图状态。
pub struct DrawState<'a> {
    /// 当前计算好的布局。
    pub layout: AdeLayout,
    /// 运行时最新快照。
    pub snapshot: &'a RuntimeSnapshot,
    /// 当前主视图。
    pub view: MainView,
    /// 当前默认新建会话后端。
    pub backend: Backend,
    /// 当前选中的项目路径。
    pub selected_project: Option<&'a PathBuf>,
    /// 当前选中的工作树路径。
    pub selected_worktree: Option<&'a PathBuf>,
    /// 是否打开右侧 Diff 面板。
    pub diff_open: bool,
    /// 单进程内嵌 IPC（或独立 `winc-aded`）是否处于活跃监听状态。
    pub ipc_active: bool,
    /// 当前选中的 Diff 文件路径。
    pub selected_diff_file: Option<&'a PathBuf>,
    /// 收件箱是否仅显示未读项。
    pub inbox_unread_only: bool,
    /// 鼠标悬停坐标。
    pub hover: (f32, f32),
    /// 顶部左侧原生/桌面窗口控制按钮右边缘距窗口左边缘的宽度。
    pub controls_left_inset: f32,
    /// 顶部右侧原生窗口控制按钮预留宽度。
    pub controls_right_inset: f32,
    /// 当前输入焦点。
    pub focus: FocusTarget,
    /// 会话多行输入框。
    pub composer: &'a TextField,
    /// Worktree 新建分支名输入框。
    pub wt_branch: &'a TextField,
    /// 跨 Bot 交付投影。
    pub delivery_items: &'a [BotItemRecord],
    /// 本地交付进度。
    pub ledger: &'a winc_ade_runtime::delivery::Ledger,
    /// 交付执行中。
    pub delivering: bool,
    /// 主区纵向滚动偏移。
    pub main_scroll: f32,
    /// 左导航纵向滚动偏移。
    pub nav_scroll: f32,
    /// Diff 正文纵向滚动偏移。
    pub diff_scroll: f32,
    /// 待确认移除的 Worktree 提示状态。
    pub pending_remove: Option<&'a PendingWorktreeRemoval>,
    /// 本帧 IME 组合预编辑文本。
    pub ime_preedit: Option<&'a str>,
    /// 左栏搜索输入框。
    pub search: &'a TextField,
    /// 左栏搜索框是否处于展开状态（有内容时也会自动保持展开）。
    pub search_open: bool,
    /// `Bots` 分区是否整体收起。
    pub bots_collapsed: bool,
    /// `项目` 分区是否整体收起。
    pub projects_collapsed: bool,
    /// 已收起子项的项目根路径集合。
    pub collapsed_projects: &'a BTreeSet<PathBuf>,
    /// 外部文件临时项目工作区（有外部文件时显示在左栏并可切入纯编辑器模式）。
    pub external_workspace: Option<&'a crate::ExternalWorkspace>,
    /// `Bots` 列表。
    pub bots: &'a [BotEntry],
    /// 正在展开内联分支输入框的项目路径。
    pub wt_input_project: Option<&'a PathBuf>,
    /// 每个项目在侧栏中设为可见的工作树路径列表（严格保持打开顺序，未出现的默认隐藏）。
    pub visible_worktrees: &'a BTreeMap<PathBuf, Vec<PathBuf>>,
    /// 通过派工创建的临时工作区路径集合（UI 标注 `临时` 徽章）。
    pub temp_worktrees: &'a BTreeSet<PathBuf>,
    /// Source Bot identifiers for temporary dispatched worktrees.
    pub temp_worktree_bots: &'a BTreeMap<PathBuf, String>,
    /// 当前打开了 `···` 工作区显隐菜单的项目路径。
    pub wt_menu_project: Option<&'a PathBuf>,
    /// 当前打开了工作区卡片 `+` 客户端选择浮层的 `(repo, worktree)`。
    pub wt_client_picker: Option<(&'a Path, &'a Path)>,
    /// 是否打开了工作区顶部 `+` 新建会话的客户端选择浮层。
    pub client_picker_open: bool,
    /// 「新建 / 编辑 Bot」弹窗状态（为 `Some` 时在顶层渲染并遮蔽原生面板）。
    pub bot_modal: Option<BotModalState<'a>>,
    /// Bot 同步配置弹窗。
    pub bot_sync_modal: Option<BotSyncModalState<'a>>,
    /// Bot 卡片右键上下文菜单状态。
    pub bot_menu: Option<BotMenuState<'a>>,
    /// 已向下展开会话列表的工作树路径集合。
    pub expanded_worktrees: &'a BTreeSet<PathBuf>,
    /// 当前正在拖动/悬停的分隔条。
    pub active_divider: Option<crate::layout::DragDivider>,
    /// 是否将中心主工作区交给宿主挂载的真实 `winc-agent` 面板。
    pub mount_real_agent: bool,
    /// 当前右边栏显示模式。
    pub right_mode: RightPaneMode,
    /// 右侧功能区是否挂载 Bot 内容。
    pub shows_bot_tools: bool,
    /// 宿主当前编辑/审阅区的锁定（只读）状态。
    pub editor_lock: Option<ShellEditorLock>,
    /// 宿主当前仓库的 Git 分支与底部日志面板状态。
    pub git: &'a ShellGitStatus,
    /// 宿主当前代理连接状态（未启用时为 `None`）。
    pub proxy: Option<ShellProxyStatus>,
    /// 宿主当前已挂载与停放的原生 `winc-agent` 会话摘要列表（只读）。
    pub agent_sessions: &'a [ShellAgentSession],
    /// 普通会话逐 tab 的已查看完成时间，以后端与会话 ID 区分。
    pub viewed_completions: &'a BTreeMap<(String, String), std::time::Instant>,
    /// Bot 会话逐 tab 的已查看完成时间，以后端与会话 ID 区分。
    pub viewed_bot_completions: &'a BTreeMap<(String, String), std::time::Instant>,
    /// 有后台任务成功完成且尚未查看的工作区。
    pub unread_worktrees: &'a BTreeSet<&'a Path>,
    /// 有后台任务成功完成且尚未查看的 Bot ID 集合。
    pub unread_bots: &'a BTreeSet<&'a str>,
    /// 每个 Bot 的待处理（`Open`）任务单计数（按 `to_bot` 汇总）。
    pub open_items_by_bot: &'a BTreeMap<String, usize>,
    /// 当前正在查看的普通工作区，排除共享目录的 Bot 聊天。
    pub active_worktree: Option<&'a Path>,
    /// 已连接 CLI Agent 的聚合额度快照（Codex 实时上报 + Antigravity `agy -p "/usage"` 后台探测）。
    pub agent_quotas: &'a [winc_ade_runtime::AgentQuotaSnapshot],
    /// 额度浮窗当前是否打开。
    pub quota_popover_open: bool,
    /// 后台额度探测是否正在进行中。
    pub quota_refreshing: bool,
    /// 当前已连接的 Agent 后端显示顺序（由 `agent.clientOrder` 配置决定，未配置时使用默认顺序）。
    pub client_order: [Backend; 4],
    /// 当前 Unix 秒时间戳（用于相对时间展示）。
    pub now_secs: u64,
    /// Bot 右边栏状态（任务单 / 文件速览）。
    pub bot_panel: BotPanelState<'a>,
}

/// 一帧绘制完成后的输出元数据。
#[derive(Debug, Default)]
pub struct DrawOutput {
    /// 可点击命中区域列表。
    pub hits: Vec<HitRegion>,
    /// 顶部拖动带内需要排除拖动的按钮矩形。
    pub caption_excludes: Vec<Rect>,
    /// 当前聚焦输入框的 IME 光标锚点。
    pub ime_cursor: Option<Rect>,
    /// 主区可滚动最大范围。
    pub main_max_scroll: f32,
    /// 左栏可滚动最大范围。
    pub nav_max_scroll: f32,
    /// Whether a running worktree indicator is visible.
    pub nav_animating: bool,
    /// Diff 正文可滚动最大范围。
    pub diff_max_scroll: f32,
    /// Bot 右边栏可滚动最大范围。
    pub bot_panel_max_scroll: f32,
    /// Resolved offset of a requested detail record.
    pub bot_panel_scroll_to: Option<f32>,
    /// 本帧请求宿主挂载真实 `winc-agent` 面板的逻辑矩形。
    pub agent_rect: Option<Rect>,
    /// 模式切换按钮的绘制、点击与标题栏排除矩形。
    pub mode_button: Option<Rect>,
    /// 本帧请求宿主挂载原生审阅区 / 全屏编辑器的逻辑矩形。
    pub editor_rect: Option<Rect>,
    /// 本帧请求宿主挂载经典 Winc 功能区侧栏（文件树 / 搜索 / Git）的逻辑矩形。
    pub tools_rect: Option<Rect>,
    /// 本帧状态栏中 Git 分支按钮的矩形（供宿主分支选择器向上贴齐锚点）。
    pub git_branch_rect: Option<Rect>,
    /// 本帧状态栏中代理状态按钮的矩形（供宿主菜单与悬停提示锚定）。
    pub proxy_status_rect: Option<Rect>,
    /// 本帧状态栏中 Agent 额度条矩形（供顶层浮窗贴齐锚点）。
    pub quota_anchor_rect: Option<Rect>,
}
