//! Winc ADE 主窗口布局几何与命中测试模型（左/中/右浮动卡片 + 底部状态栏）。
//!
//! 尺寸与圆角直接复用 `winc_theme` 中的经典 Winc 常量，去掉独立的通栏顶部工具条，
//! 保持与经典 Winc 一致的「底框 + 圆角卡片岛 + 无边底部状态栏」视觉语言。

use std::path::PathBuf;

use cpui_render::Rect;
use winc_ade_runtime::{ApprovalDecision, Backend, BotItemVerdict};
use winc_theme::{ISLAND_GAP, ISLAND_MARGIN, STATUS_HEIGHT, TOP_BAR};

/// 顶部空白拖动带高度（覆盖卡片上留白与卡片内无框标题行）。
pub const DRAG_STRIP_HEIGHT: f32 = ISLAND_MARGIN + TOP_BAR;

/// 左/中/右默认比例（15% : 70% : 15%）。
pub const DEFAULT_NAV_RATIO: f32 = 0.15;
/// 右侧功能区/审阅区默认比例（15%）。
pub const DEFAULT_RIGHT_RATIO: f32 = 0.15;
/// 持久化分栏比例下限。
pub const MIN_PANE_RATIO: f32 = 0.08;
/// 持久化分栏比例上限。
pub const MAX_PANE_RATIO: f32 = 0.45;

/// 左侧导航卡片宽度下限（逻辑像素）。
pub const NAV_MIN_WIDTH: f32 = 200.0;

/// 左侧导航卡片宽度上限（逻辑像素）。
pub const NAV_MAX_WIDTH: f32 = 420.0;

/// 右侧 Diff 卡片默认宽度（逻辑像素）。
pub const DEFAULT_DIFF_WIDTH: f32 = 320.0;

/// 右侧功能区/审阅区宽度下限（逻辑像素，确保文件/搜索/Git 切换按钮与窗口按钮同行不重叠）。
pub const DIFF_MIN_WIDTH: f32 = 280.0;

/// 右侧 Diff 卡片宽度上限（逻辑像素）。
pub const DIFF_MAX_WIDTH: f32 = 560.0;

/// 正在拖动的分栏分隔条（与经典 Winc 相同的 `ISLAND_GAP = 6.0` 宽度）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragDivider {
    /// 左侧导航与中间主区之间的分隔条。
    Nav,
    /// 中间主区与右侧 Diff 面板之间的分隔条。
    Diff,
}

/// 右侧 Diff 卡片显示时所需的最小窗口宽度（逻辑像素）。
pub const DIFF_MIN_WINDOW_WIDTH: f32 = 820.0;

/// 会话卡片底部多行输入区默认高度（逻辑像素）。
pub const COMPOSER_HEIGHT: f32 = 96.0;

/// 卡片内部无框标题行高度（逻辑像素）。
pub const PANE_HEADER_HEIGHT: f32 = TOP_BAR;

/// 右边栏显示模式（审阅区与功能区协作/互斥）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RightPaneMode {
    /// 默认状态：主工作区（Agent）+ 右侧功能区（Winc 文件树/搜索/Git），审阅区隐藏。
    #[default]
    Tools,
    /// 从主工作区点击文件进入：主工作区 + 审阅区（编辑器/Diff/预览），功能区隐藏。
    Review,
    /// 从模式切换按钮或功能区文件进入：隐藏 Agent，显示完整编辑器和已展开的功能区。
    FullscreenEditor,
    /// Bot content inside the host tools island, below its shared header.
    BotPanel,
    /// Native terminal in the shared right sidebar.
    Terminal,
    /// 外部文件临时项目模式（拖入或右键打开外部文件）：
    /// 隐藏主工作区 Agent 与右侧工具栏，临时文件编辑器占据整个主工作区。
    ExternalEditor,
}

/// Bot 右边栏当前激活的页签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BotPanelTab {
    /// Bot overview, always first when entering a Bot.
    #[default]
    Overview,
    /// Received and outgoing Bot tasks.
    Items,
    /// 当前 Bot 的会话与派工记录。
    Chats,
    /// Bot Home 人设、记忆与技能文件速览。
    Files,
    /// Machine-local scheduled Bot prompts.
    Schedules,
}

/// 中间主区当前展示的视图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MainView {
    /// 当前选中会话的对话、待办审批与输入区。
    #[default]
    Session,
    /// 统一持久化收件箱列表。
    Inbox,
    /// 全局交付。
    Delivery,
}

/// 当前键盘焦点所在的输入框。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusTarget {
    /// Bot 文件名输入框。
    HomeName,
    /// 无文本输入焦点。
    #[default]
    None,
    /// 左侧栏搜索框。
    Search,
    /// 会话多行输入框。
    Composer,
    /// 左侧 Worktree 新建分支名输入框。
    WorktreeBranch,
    /// 新建 Bot 弹窗中的名称输入框。
    BotName,
    /// Bot 同步仓库地址输入框。
    BotSyncUrl,
    /// 新建 Bot 弹窗中的系统提示词输入框。
    BotPrompt,
}

/// 界面可点击元素的逻辑目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitTarget {
    // 导航与全局操作（原顶部栏按钮均收敛到左栏和底部状态栏）
    /// 打开系统目录选择器添加项目。
    AddProject,
    /// 在当前选中项目/工作树启动新会话（默认第一个客户端）。
    NewSession,
    /// 在指定项目根目录启动新会话。
    NewSessionInProject(PathBuf),
    /// 打开/关闭指定工作树卡片 `+` 按钮的客户端选择浮层。
    ToggleWorktreeClientPicker(PathBuf, PathBuf),
    /// 使用指定客户端在指定项目的具体工作树新建会话 Tab。
    NewSessionInWorktreeWithBackend {
        /// 项目根路径。
        repo: PathBuf,
        /// 目标工作树路径。
        worktree: PathBuf,
        /// 所选客户端后端。
        backend: Backend,
    },
    /// 打开/关闭顶部 `+` 新建会话的客户端选择浮层。
    ToggleClientPicker,
    /// 使用指定客户端在当前工作树新建会话 Tab。
    NewSessionWithBackend(Backend),
    /// 关闭客户端选择浮层。
    ClosePopovers,
    /// 展开或折叠右侧只读 Diff 面板。
    ToggleDiff,
    /// Open or collapse the native right sidebar terminal.
    ToggleTerminal,
    /// 开启或关闭单进程内嵌回环 IPC 监听（供 `winc-ade dispatch` 连接）。
    ToggleIpc,
    /// 在 Agent 主工作区与完整编辑器之间切换，审阅时返回 Agent。
    ToggleEditorMode,
    /// 打开宿主基础设置窗口。
    OpenSettings,
    /// 打开或关闭状态栏代理状态快捷菜单。
    ToggleProxyMenu,
    /// 切换当前编辑/审阅区的锁定（只读）状态。
    ToggleEditorLock,
    /// 打开或关闭状态栏 Git 分支选择器。
    ToggleGitBranchPicker,
    /// 打开或隐藏底部 Git 日志面板。
    ToggleGitPanel,
    /// 打开或关闭底部已连接 CLI Agent 额度浮窗。
    ToggleQuotaPopover,
    /// 关闭底部额度浮窗。
    CloseQuotaPopover,
    /// 手动刷新 CLI Agent 额度（如后台触发 `agy -p "/usage"`）。
    RefreshAgentQuotas,
    /// 拦截顶层浮窗内部空白点击，避免误关闭或穿透到底层面板。
    ConsumeOverlay,

    // 左侧导航（Inbox / 按需搜索 / Bots / 可折叠项目树）
    /// 聚焦左侧栏搜索框。
    FocusSearch,
    /// 展开或收起左侧栏搜索框。
    ToggleSearch,
    /// 清空左侧栏搜索框文本并保持聚焦。
    ClearSearch,
    /// 展开/折叠整个 `Bots` 分区。
    ToggleBotsSection,
    /// 打开新建 Bot 弹窗（如「小秘书」）。
    AddBot,
    /// 打开 Bot 同步配置。
    PickBotsRoot,
    /// 聚焦同步仓库地址。
    BotSyncUrlInput,
    /// 选择同步目录。
    BotSyncPickFolder,
    /// 恢复默认同步目录。
    BotSyncUseDefaultFolder,
    /// 切换自动同步。
    BotSyncToggleAuto,
    /// Maintenance panel action.
    Maintenance(usize),
    /// 保存同步设置并同步。
    BotSyncSave,
    /// 关闭同步配置弹窗。
    BotSyncCancel,
    /// 同步仓库并重新扫描共享目录中的 bot.json。
    RefreshBotsFromRoot,
    /// 关闭新建 Bot 弹窗。
    CloseBotModal,
    /// 聚焦新建 Bot 弹窗中的名称输入框。
    FocusBotName,
    /// 聚焦新建 Bot 弹窗中的系统提示词输入框。
    FocusBotPrompt,
    /// 选择 Bot 预设头像（`None` 表示使用名称首字）。
    PickBotAvatar(Option<String>),
    /// 选择 Bot 头像背景色槽位下标（`None` 表示自动分配）。
    PickBotColor(Option<u8>),
    /// 选择新建 Bot 的默认客户端。
    PickBotBackend(Backend),
    /// 为新建 Bot 选择可选工作目录。
    PickBotFolder,
    /// 解除代码库绑定。
    ClearBotFolder,
    /// 切换 Bot 的独立记忆开关（`MEMORY.md` / `memory/*.md`）。
    ToggleBotMemory,
    /// 确认创建 Bot 并持久化。
    ConfirmCreateBot,
    /// 打开编辑 Bot 弹窗（支持重命名、切换默认客户端、修改提示词与目录）。
    EditBot(String),
    /// 在系统文件管理器中打开指定 Bot 的独立控制目录（`SOUL.md` / `MEMORY.md` / `skills/`）。
    OpenBotFolder(String),
    /// 关闭 Bot 右键菜单。
    CloseBotMenu,
    /// 删除指定 Bot。
    DeleteBot(String),
    /// 在指定 Bot 下新建子会话。
    AddBotSession(String),
    /// 展开/折叠某个 Bot 下的子会话。
    ToggleBot(String),
    /// 打开某个 Bot 下的会话。
    OpenBot(String),
    /// Open the dispatch source Bot and its session Tab.
    OpenDispatchBot {
        /// Source Bot identifier.
        bot_id: String,
        /// Dispatched worktree path.
        worktree: PathBuf,
    },
    /// 展开/折叠整个 `项目` 分区。
    ToggleProjectsSection,
    /// 切换主区视图（会话 / 收件箱）。
    SelectView(MainView),
    /// 展开/折叠指定项目下的工作树列表（同时设为当前项目）。
    ToggleProject(PathBuf),
    /// 打开/关闭某个项目的 `···` 工作区显隐管理菜单。
    ToggleWorktreeMenu(PathBuf),
    /// 切换某个工作区在侧栏中的显隐状态。
    ToggleWorktreeVisibility(PathBuf, PathBuf),
    /// 设置某个项目/工作区的默认客户端后端（`None` 表示跟随来源 Bot）。
    SetProjectBackend {
        /// 仓库主目录。
        repo: PathBuf,
        /// 默认客户端后端；`None` 表示跟随来源 Bot。
        backend: Option<Backend>,
    },
    /// 刷新指定项目的 Worktree 列表。
    RefreshWorktrees(PathBuf),
    /// 展开或折叠内联 Worktree 分支名输入行。
    ToggleWorktreeInput(PathBuf),
    /// 聚焦 Worktree 分支名输入框。
    FocusWorktreeInput,
    /// 使用当前输入的分支名创建 Worktree。
    CreateWorktree(PathBuf),
    /// 选中某个 Worktree 作为新建会话与 Diff 根目录。
    SelectWorktree(PathBuf, PathBuf),
    /// 展开/收起某个 Worktree 卡片下的会话列表（显示 Tab 标题与相对时间）。
    ToggleWorktreeSessions(PathBuf),
    /// 触发指定 Worktree 的移除前检查。
    RequestRemoveWorktree(PathBuf, PathBuf),
    /// 确认移除检查后的 Worktree。
    ConfirmRemoveWorktree {
        /// 仓库主目录。
        repo: PathBuf,
        /// 待移除的工作树路径。
        path: PathBuf,
        /// 是否强制移除。
        force: bool,
    },
    /// 取消移除确认条。
    CancelRemoveWorktree,
    /// 选中（未连接时自动恢复）指定会话。
    SelectSession(String),
    /// 关闭指定会话的后台连接。
    CloseSession(String),
    /// 选中原生 `winc-agent` 面板中的指定会话。
    SelectAgentSession {
        /// 工作树根目录。
        worktree: PathBuf,
        /// 客户端后端标识。
        backend_key: String,
        /// 会话 ID。
        session_id: String,
    },
    /// 关闭原生 `winc-agent` 面板中的指定会话标签。
    CloseAgentSession {
        /// 工作树根目录。
        worktree: PathBuf,
        /// 客户端后端标识。
        backend_key: String,
        /// 会话 ID。
        session_id: String,
    },

    // 会话主区
    /// 聚焦底部多行输入框。
    Composer,
    /// 发送输入框中的提示词。
    SendPrompt,
    /// 中断当前会话活跃 Turn。
    StopTurn,
    /// 响应待处理审批。
    RespondApproval {
        /// 运行时全局审批 ID。
        approval_id: u64,
        /// 用户决策。
        decision: ApprovalDecision,
    },
    /// 接受待处理提问（空字段确认）。
    AcceptElicitation(u64),
    /// 拒绝待处理提问。
    DeclineElicitation(u64),

    // 收件箱视图
    /// 切换收件箱「仅未读 / 全部」过滤。
    ToggleInboxFilter,
    /// 跳转到收件箱条目对应的会话并标记该条目已读。
    InboxJumpSession {
        /// 收件箱条目 ID。
        id: String,
        /// 目标会话 ID。
        session_id: String,
    },
    /// 标记收件箱条目已读。
    InboxMarkRead(String),
    /// 标记所有未读收件箱条目已读。
    InboxMarkAllRead,
    /// 归档收件箱条目。
    InboxArchive(String),

    // 右侧 Diff 面板
    /// 刷新当前工作树的 Diff 列表。
    RefreshDiff,
    /// 选中某个文件拉取只读 unified diff。
    SelectDiffFile(PathBuf),

    // 右侧 Bot 面板
    /// 在 `RightPaneMode::Tools` 与 `RightPaneMode::BotPanel` 之间切换（切入 `BotPanel` 时置 `diff_open = true`）。
    ToggleBotPanel,
    /// Select a classic right-pane tools view.
    SelectToolsView(winc_app::shell::ShellToolsView),
    /// 指定 `bot_id` 并打开右栏 `BotPanel`。
    OpenBotPanel(String),
    /// 切换 Bot 面板当前页签（`Items` / `Chats` / `Files` / `Schedules`）。
    SelectBotPanelTab(BotPanelTab),
    /// Open the exact existing task or schedule in its detail tab.
    ShowBotItem(String),
    /// 查看合入单相对目标分支的变更。
    DeliveryDiff(String),
    /// 主人确认。
    ApprovePlan(String, u64),
    /// 交付策略。
    DeliverySetting(usize),
    /// 执行指定合入单。
    AcceptDelivery(String, u64),
    /// 合入或核对已验收提交。
    Deliver(String, u64, Option<bool>),
    /// 人工关闭/归档指定合入提案（不做任何 Git 写入）。
    DismissDelivery(String, u64),
    /// 恢复已归档的合入提案为待决状态。
    RestoreDelivery(String),
    /// Bring the selected schedule into view.
    ShowBotSchedule(String),
    /// Toggle a shared schedule definition.
    ToggleScheduleEnabled {
        /// Owning Bot ID.
        bot_id: String,
        /// Schedule ID within the Bot.
        schedule_id: String,
    },
    /// Trigger one local run immediately.
    RunScheduleNow {
        /// Owning Bot ID.
        bot_id: String,
        /// Schedule ID within the Bot.
        schedule_id: String,
    },
    /// Delete a definition and its local run state.
    DeleteSchedule {
        /// Owning Bot ID.
        bot_id: String,
        /// Schedule ID within the Bot.
        schedule_id: String,
    },
    /// Reload all Bot schedule files.
    RefreshSchedules,
    /// 关闭 Bot 面板，切回 `RightPaneMode::Tools`。
    CloseBotPanel,
    /// 在 Bot 面板内切换当前查看的 Bot。
    SelectBotPanelBot(String),
    /// 展开或折叠「已完成」任务单分组。
    ToggleBotItemSectionDone,
    /// 展开或收起某条任务单的「完成」内联操作栏。
    ToggleBotItemActionComplete(String),
    /// 展开或收起某条任务单的「转交」内联操作栏。
    ToggleBotItemActionReassign(String),
    /// 提交完成一条 Bot Item 任务单。
    CompleteBotItem {
        /// 任务单 ID。
        id: String,
        /// 可选结论（审查类任务单可用）。
        verdict: Option<BotItemVerdict>,
        /// 期望的当前版本号（乐观锁）。
        expected_version: u64,
    },
    /// 提交转交一条 Bot Item 任务单给其他 Bot。
    ReassignBotItem {
        /// 任务单 ID。
        id: String,
        /// 目标 Bot ID。
        to_bot: String,
        /// 期望的当前版本号（乐观锁）。
        expected_version: u64,
    },
    /// 跳转到任务单关联的工作树。
    JumpBotItemWorktree(PathBuf),
    /// 在 `Files` 页签内打开指定文件的只读预览。
    OpenBotFile(PathBuf),
    /// 开始文件或目录操作。
    HomeEdit(crate::HomeAction, PathBuf),
    /// 确认文件操作。
    HomeApply,
    /// 取消文件操作。
    HomeCancel,
    /// 聚焦文件名输入框。
    HomeInput,
    /// 刷新 Bot Home。
    HomeRefresh,
    /// 在编辑器打开文件。
    HomeEditor(PathBuf),
    /// 关闭文件只读预览，返回 Bot Home 文件列表。
    CloseBotFilePreview,
    /// 取消处于 `queued` / `running` 状态的派工。
    CancelDispatch(String),
    /// 重试处于 `failed` 状态的派工。
    RetryDispatch(String),

    // 临时项目（外部文件）
    /// 激活临时外部文件项目（切入纯编辑器模式）。
    SelectExternalWorkspace,
    /// 展开或折叠左侧导航中的临时项目列表。
    ToggleExternalWorkspace,
    /// 在临时外部文件项目中切换打开指定文件。
    OpenExternalFile(PathBuf),
    /// 关闭临时外部文件项目中的单个文件。
    CloseExternalFile(PathBuf),
    /// 关闭整个临时外部文件项目（未保存文件将由宿主弹窗确认）。
    CloseExternalWorkspace,
}

/// 一条带屏幕矩形的命中区域（后注册的项优先级更高）。
#[derive(Debug, Clone, PartialEq)]
pub struct HitRegion {
    /// 逻辑像素矩形。
    pub rect: Rect,
    /// 命中后触发的目标。
    pub target: HitTarget,
}

/// 计算后的主窗口分栏矩形集合（无通栏顶栏：左导航 / 主工作区 / 审阅区 / 功能区 + 底部状态栏）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdeLayout {
    /// 整窗范围。
    pub bounds: Rect,
    /// 左侧固定导航卡片范围。
    pub nav: Rect,
    /// 左/中分隔拖动条（宽度等于 `ISLAND_GAP = 6.0`）。
    pub nav_divider: Rect,
    /// 中间主区卡片范围（全屏编辑器模式下为 `Rect::default()` 且 `main_visible == false`）。
    pub main: Rect,
    /// 主工作区是否可见（全屏编辑器模式下隐藏）。
    pub main_visible: bool,
    /// 审阅区 / 全屏编辑器卡片范围（默认 `Tools` 模式下隐藏）。
    pub review: Option<Rect>,
    /// 主区与右栏（或全屏编辑器与功能区）分隔拖动条（宽度等于 `ISLAND_GAP = 6.0`）。
    pub diff_divider: Option<Rect>,
    /// 右侧功能区卡片范围（`Review` 模式下隐藏；兼容保留 `diff` 字段名）。
    pub diff: Option<Rect>,
    /// 底部状态栏范围。
    pub status_bar: Rect,
}

impl AdeLayout {
    /// 使用默认栏宽计算浮动卡片布局。
    #[must_use]
    pub fn compute(bounds: Rect, diff_open: bool) -> Self {
        Self::compute_with_widths(bounds, diff_open, None, None)
    }

    /// 根据窗口范围、右侧面板开关和用户拖拽保存的栏宽比例计算浮动卡片布局。
    #[must_use]
    pub fn compute_with_widths(
        bounds: Rect,
        diff_open: bool,
        nav_ratio: Option<f32>,
        right_ratio: Option<f32>,
    ) -> Self {
        Self::compute_with_mode(
            bounds,
            diff_open,
            RightPaneMode::Tools,
            nav_ratio,
            right_ratio,
        )
    }

    /// 根据右边栏模式（`Tools` / `Review` / `FullscreenEditor`）与栏宽比例计算各浮动卡片矩形。
    #[must_use]
    pub fn compute_with_mode(
        bounds: Rect,
        right_open: bool,
        right_mode: RightPaneMode,
        nav_ratio: Option<f32>,
        right_ratio: Option<f32>,
    ) -> Self {
        Self::compute_with_review_ratio(
            bounds,
            right_open,
            right_mode,
            nav_ratio,
            right_ratio,
            None,
        )
    }

    /// 根据右边栏模式、常驻栏宽比例以及审阅区临时分屏比例（默认 `0.5`，即占导航栏右侧一半）计算布局。
    #[must_use]
    pub fn compute_with_review_ratio(
        bounds: Rect,
        right_open: bool,
        right_mode: RightPaneMode,
        nav_ratio: Option<f32>,
        right_ratio: Option<f32>,
        review_ratio: Option<f32>,
    ) -> Self {
        Self::compute_with_bottom_cut(
            bounds,
            right_open,
            right_mode,
            nav_ratio,
            right_ratio,
            review_ratio,
            0.0,
        )
    }

    /// 同 [`Self::compute_with_review_ratio`]，并从左/中/右浮动卡片底端裁切出 `bottom_cut` 高度
    /// 以停靠底部 Git 日志面板（含 `ISLAND_GAP`）。
    #[must_use]
    pub fn compute_with_bottom_cut(
        bounds: Rect,
        right_open: bool,
        right_mode: RightPaneMode,
        nav_ratio: Option<f32>,
        right_ratio: Option<f32>,
        review_ratio: Option<f32>,
        bottom_cut: f32,
    ) -> Self {
        let status_h = STATUS_HEIGHT.min(bounds.h);
        let status_bar = Rect::new(bounds.x, bounds.bottom() - status_h, bounds.w, status_h);

        let top = bounds.y + ISLAND_MARGIN;
        let card_h = (status_bar.y - top - bottom_cut.max(0.0)).max(0.0);
        let inner_x = bounds.x + ISLAND_MARGIN;
        let inner_w = (bounds.w - ISLAND_MARGIN * 2.0).max(0.0);

        let desired_nav = inner_w * nav_ratio.unwrap_or(DEFAULT_NAV_RATIO);
        let nav_w = desired_nav
            .clamp(NAV_MIN_WIDTH, NAV_MAX_WIDTH)
            .min((inner_w - 300.0).max(NAV_MIN_WIDTH.min(inner_w)))
            .min(inner_w);
        let nav = Rect::new(inner_x, top, nav_w, card_h);
        let nav_divider = Rect::new(nav.right(), top, ISLAND_GAP, card_h);

        let rest_x = nav.right() + ISLAND_GAP;
        let rest_w = (inner_x + inner_w - rest_x).max(0.0);
        let can_split = bounds.w >= DIFF_MIN_WINDOW_WIDTH && rest_w >= 520.0;
        let desired_right = inner_w * right_ratio.unwrap_or(DEFAULT_RIGHT_RATIO);
        let side_w = desired_right
            .clamp(DIFF_MIN_WIDTH, DIFF_MAX_WIDTH)
            .min((rest_w - ISLAND_GAP - 280.0).max(0.0));

        let (main, main_visible, review, diff_divider, diff) = match right_mode {
            RightPaneMode::FullscreenEditor => {
                if right_open && can_split {
                    let rev_w = (rest_w - ISLAND_GAP - side_w).max(0.0);
                    let rev_r = Rect::new(rest_x, top, rev_w, card_h);
                    let div_r = Rect::new(rev_r.right(), top, ISLAND_GAP, card_h);
                    let tools_r = Rect::new(div_r.right(), top, side_w, card_h);
                    (
                        Rect::default(),
                        false,
                        Some(rev_r),
                        Some(div_r),
                        Some(tools_r),
                    )
                } else {
                    (
                        Rect::default(),
                        false,
                        Some(Rect::new(rest_x, top, rest_w, card_h)),
                        None,
                        None,
                    )
                }
            }
            RightPaneMode::Review => {
                if can_split {
                    let usable = (rest_w - ISLAND_GAP).max(0.0);
                    let min_pane = DIFF_MIN_WIDTH.min(usable * 0.5);
                    let rev_w = (usable * review_ratio.unwrap_or(0.5))
                        .clamp(min_pane, (usable - min_pane).max(min_pane));
                    let main_w = (usable - rev_w).max(0.0);
                    let main_r = Rect::new(rest_x, top, main_w, card_h);
                    let div_r = Rect::new(main_r.right(), top, ISLAND_GAP, card_h);
                    let rev_r = Rect::new(div_r.right(), top, rev_w, card_h);
                    (main_r, true, Some(rev_r), Some(div_r), None)
                } else {
                    (
                        Rect::default(),
                        false,
                        Some(Rect::new(rest_x, top, rest_w, card_h)),
                        None,
                        None,
                    )
                }
            }
            RightPaneMode::ExternalEditor => (
                Rect::default(),
                false,
                Some(Rect::new(rest_x, top, rest_w, card_h)),
                None,
                None,
            ),
            RightPaneMode::Tools | RightPaneMode::BotPanel | RightPaneMode::Terminal => {
                if right_open && can_split {
                    let main_w = (rest_w - ISLAND_GAP - side_w).max(0.0);
                    let main_r = Rect::new(rest_x, top, main_w, card_h);
                    let div_r = Rect::new(main_r.right(), top, ISLAND_GAP, card_h);
                    let tools_r = Rect::new(div_r.right(), top, side_w, card_h);
                    (main_r, true, None, Some(div_r), Some(tools_r))
                } else {
                    (
                        Rect::new(rest_x, top, rest_w, card_h),
                        true,
                        None,
                        None,
                        None,
                    )
                }
            }
        };

        Self {
            bounds,
            nav,
            nav_divider,
            main,
            main_visible,
            review,
            diff_divider,
            diff,
            status_bar,
        }
    }

    /// 命中检测左右分栏分隔条（在 6px `ISLAND_GAP` 上加 ±2px 舒适热区）。
    #[must_use]
    pub fn divider_at(&self, x: f32, y: f32) -> Option<DragDivider> {
        let slop = 2.0;
        let nav_hit = Rect::new(
            self.nav_divider.x - slop,
            self.nav_divider.y,
            self.nav_divider.w + slop * 2.0,
            self.nav_divider.h,
        );
        if nav_hit.contains(x, y) {
            return Some(DragDivider::Nav);
        }
        if let Some(d) = self.diff_divider {
            let diff_hit = Rect::new(d.x - slop, d.y, d.w + slop * 2.0, d.h);
            if diff_hit.contains(x, y) {
                return Some(DragDivider::Diff);
            }
        }
        None
    }
}

/// 从后向前遍历命中列表，返回包含 `(x, y)` 的最上层目标。
#[must_use]
pub fn hit_test(regions: &[HitRegion], x: f32, y: f32) -> Option<HitTarget> {
    regions
        .iter()
        .rev()
        .find(|r| r.rect.contains(x, y))
        .map(|r| r.target.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_panel_matches_tools_geometry_when_open_and_closed() {
        let bounds = Rect::new(0.0, 0.0, 1280.0, 720.0);
        for right_open in [true, false] {
            let tools = AdeLayout::compute_with_bottom_cut(
                bounds,
                right_open,
                RightPaneMode::Tools,
                Some(0.18),
                Some(0.24),
                None,
                0.0,
            );
            let bot = AdeLayout::compute_with_bottom_cut(
                bounds,
                right_open,
                RightPaneMode::BotPanel,
                Some(0.18),
                Some(0.24),
                None,
                0.0,
            );
            let terminal = AdeLayout::compute_with_bottom_cut(
                bounds,
                right_open,
                RightPaneMode::Terminal,
                Some(0.18),
                Some(0.24),
                None,
                0.0,
            );
            assert_eq!(terminal, tools);
            assert_eq!(bot, tools);
            assert_eq!(bot.diff.is_some(), right_open);
            assert_eq!(bot.diff_divider.is_some(), right_open);
            assert!(bot.main_visible);
            assert!(bot.review.is_none());
        }
    }
}
