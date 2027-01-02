//! Winc ADE 界面绘制逻辑（原生 Winc 圆角卡片岛 + Orca 式侧栏操作 + 底部状态栏）。
//!
//! 视觉原则：
//! - 窗口底色使用 `p.frame_bg`，左/中/右三块内容以 `RADIUS_ISLAND`（10px）浮动圆角卡片呈现，
//!   卡片间留出 `ISLAND_GAP`（6px）自然间距，避免生硬的全屏 1px 网格线。
//! - 去掉独立通栏顶部栏：新建项目、新建会话、新建 Worktree 均以 `+` 图标按钮收敛到左导航栏，
//!   后端切换、Diff 开关、设置入口收敛到底部状态栏。
//! - 内部卡片使用 `p.group_bg` + 极淡描边 `p.border.alpha(0.38)`，主强调色使用
//!   `p.accent_fill` + `p.text_on_accent`，与经典 Winc 配色语义完全一致。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cpui_render::{Color, Font, Frame, LineCap, LineJoin, Rect, Stroke, StrokeStyle};
use winc_ade_runtime::{
    ApprovalDecision, Backend, BotItemKind, BotItemRecord, BotItemStatus, BotItemVerdict,
    DiffChange, DispatchRecord, DispatchStatus, InboxItem, InboxKind, InboxState, ProjectRecord,
    RuntimeSnapshot, ScheduleRecord, ScheduleRunState, ScheduleTriggerKind, SessionRecord,
    SessionStatus, TranscriptEntry, TranscriptKind, WorktreeCheckSummary, format_schedule_cadence,
    format_schedule_next_hint, schedule_run_key,
};
use winc_app::shell::{
    ShellAgentSession, ShellEditorLock, ShellFonts, ShellGitStatus, ShellProxyStatus,
};
use winc_app::ui_kit::{
    TextField, draw_client_icon, draw_mono_svg_icon, draw_winc_button, draw_winc_surface, icons,
};
use winc_theme::{
    BUTTON_SMALL, ISLAND_MARGIN, Palette, RADIUS_ISLAND, RADIUS_POPUP, RADIUS_ROW, RADIUS_TAB,
    TAB_GAP, TAB_HEIGHT, TOP_BAR, TREE_ROW,
};

mod bot_overview;
use bot_overview::draw_bot_panel_overview;

use crate::layout::{
    AdeLayout, BotPanelTab, COMPOSER_HEIGHT, DRAG_STRIP_HEIGHT, FocusTarget, HitRegion, HitTarget,
    MainView, PANE_HEADER_HEIGHT, RightPaneMode,
};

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

/// 将主工作区卡片 `layout.main` 内缩为原生 `winc-agent` 挂载矩形：
/// 顶部留 2px（与右栏 `tools_rect` 对齐，使会话 tab 与右栏图标行中心一致），左右与底部留 4px。
pub(super) fn agent_body_rect(main: Rect) -> Rect {
    Rect::new(
        main.x + 4.0,
        main.y + 2.0,
        (main.w - 8.0).max(0.0),
        (main.h - 6.0).max(0.0),
    )
}

/// 绘制整个 ADE 主界面（左导航 / 主工作区 / 审阅区 / 功能区浮动圆角卡片 + 底部状态栏）。
pub fn draw_shell(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
) -> DrawOutput {
    let mut out = DrawOutput::default();
    let layout = state.layout;
    let island_edge = p.border.alpha(0.30);

    // 浮动圆角卡片：左导航 + 可选主工作区 + 可选审阅区/编辑器 + 可选右侧功能区。
    draw_surface(
        frame,
        layout.nav,
        p.sidebar_bg,
        island_edge,
        RADIUS_ISLAND,
        layout.bounds,
    );
    if layout.main_visible {
        draw_surface(
            frame,
            layout.main,
            p.editor_bg,
            island_edge,
            RADIUS_ISLAND,
            layout.bounds,
        );
    }
    if let Some(rev) = layout.review {
        draw_surface(
            frame,
            rev,
            p.editor_bg,
            island_edge,
            RADIUS_ISLAND,
            layout.bounds,
        );
    }
    if let Some(tools_rect) = layout.diff {
        draw_surface(
            frame,
            tools_rect,
            p.sidebar_bg,
            island_edge,
            RADIUS_ISLAND,
            layout.bounds,
        );
    }

    let wt_picker_anchor = draw_nav_card(frame, p, fonts, state, &mut out);
    if layout.main_visible {
        match state.view {
            MainView::Session => {
                if state.mount_real_agent && state.selected_worktree.is_some() {
                    // 留出 4px 边距以避开 10px 圆角岛边缘，把主工作区交给原生 `winc-agent` 面板渲染与交互。
                    out.agent_rect = Some(agent_body_rect(layout.main));
                } else {
                    draw_session_card(frame, p, fonts, state, &mut out);
                }
            }
            MainView::Delivery => bot_overview::dashboard(frame, p, fonts, state, &mut out),
            MainView::Inbox => draw_inbox_card(frame, p, fonts, state, &mut out),
        }
    }
    if let Some(pane) = layout.review.or(out.agent_rect.map(|_| layout.main))
        && state.bot_modal.is_none()
        && state.bot_sync_modal.is_none()
    {
        let right =
            (pane.right() - 8.0).min(layout.bounds.right() - state.controls_right_inset - 4.0);
        if right - pane.x >= BUTTON_SMALL + 4.0 && pane.h >= 30.0 {
            let button_y = if layout.review.is_some() {
                // 审阅/编辑器头部高 30px，垂直居中放置切换按钮。
                let header_h = 30.0_f32.min(pane.h);
                pane.y + ((header_h - BUTTON_SMALL) * 0.5).max(0.0)
            } else {
                // Agent 模式下与原生 session tab 严格水平对齐（与右栏顶栏同为 TOP_BAR = 36px，顶部内缩 2px）。
                let agent_y = out.agent_rect.map_or(pane.y, |r| r.y);
                agent_y + (TOP_BAR - BUTTON_SMALL) * 0.5
            };
            let button = Rect::new(right - BUTTON_SMALL, button_y, BUTTON_SMALL, BUTTON_SMALL);
            out.mode_button = Some(button);
            out.hits.push(HitRegion {
                rect: button,
                target: HitTarget::ToggleEditorMode,
            });
            out.caption_excludes.push(button);
        }
    }
    if let Some(rev) = layout.review {
        let header_h = 30.0_f32.min(rev.h);
        let header = Rect::new(rev.x, rev.y, rev.w, header_h);
        let label = match state.right_mode {
            RightPaneMode::FullscreenEditor => "编辑器（返回 Agent）",
            RightPaneMode::ExternalEditor => "临时文件编辑器（纯编辑器模式）",
            _ => "审阅",
        };
        let label_clip = Rect::new(
            header.x,
            header.y,
            out.mode_button
                .map_or(header.w, |button| (button.x - header.x - 4.0).max(0.0)),
            header.h,
        );
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (header.x + 12.0, fonts.ui_baseline(header, fonts.ui_small)),
            label,
            p.text_muted,
            label_clip,
        );
        frame.rect_clipped(
            Rect::new(
                rev.x + 1.0,
                header.bottom() - 1.0,
                (rev.w - 2.0).max(0.0),
                1.0,
            ),
            0.0,
            p.border.alpha(0.32),
            rev,
        );
        let body = Rect::new(
            rev.x + 4.0,
            header.bottom(),
            (rev.w - 6.0).max(0.0),
            (rev.bottom() - header.bottom() - 2.0).max(0.0),
        );
        if state.mount_real_agent {
            out.editor_rect = Some(body);
        } else {
            draw_diff_card(frame, p, fonts, state, body, &mut out);
        }
    }
    if let Some(tools_rect) = layout.diff {
        if state.shows_bot_tools {
            out.tools_rect = Some(Rect::new(
                tools_rect.x + 4.0,
                tools_rect.y + 2.0,
                (tools_rect.w - 6.0).max(0.0),
                (tools_rect.h - 4.0).max(0.0),
            ));
            draw_bot_panel_card(frame, p, fonts, state, tools_rect, &mut out);
        } else if state.mount_real_agent {
            // 与顶部窗口控制按钮（— □ ×）同一行对齐，让「文件 / 搜索 / Git」按钮紧贴右栏顶部左侧；
            // 左侧留出 4px 间距，避免与分隔条 ±2px 命中热区重叠导致拖拽抢占。
            let body = Rect::new(
                tools_rect.x + 4.0,
                tools_rect.y + 2.0,
                (tools_rect.w - 6.0).max(0.0),
                (tools_rect.h - 4.0).max(0.0),
            );
            out.tools_rect = Some(body);
        } else {
            draw_diff_card(frame, p, fonts, state, tools_rect, &mut out);
        }
    }
    // 悬停或拖动分隔条时给出柔和强调色指示线
    if let Some(div) = state.active_divider {
        let r = match div {
            crate::layout::DragDivider::Nav => Some(layout.nav_divider),
            crate::layout::DragDivider::Diff => layout.diff_divider,
        };
        if let Some(r) = r {
            let line = Rect::new(
                r.x + (r.w - 2.0) * 0.5,
                r.y + 12.0,
                2.0,
                (r.h - 24.0).max(0.0),
            );
            frame.rect_clipped(line, 1.0, p.accent.alpha(0.55), layout.bounds);
        }
    }
    draw_status_bar(frame, p, fonts, state, &mut out);
    if let (Some((repo, wt)), Some(anchor)) = (state.wt_client_picker, wt_picker_anchor) {
        draw_client_picker_popover(
            frame,
            p,
            fonts,
            state.client_order,
            anchor,
            layout.nav,
            state.hover,
            &mut out,
            true,
            Some(layout.bounds),
            |backend| HitTarget::NewSessionInWorktreeWithBackend {
                repo: repo.to_path_buf(),
                worktree: wt.to_path_buf(),
                backend,
            },
        );
    }
    if let Some(menu) = &state.bot_menu {
        draw_bot_context_menu(frame, p, fonts, state, menu, &mut out);
    }
    if let Some(modal) = &state.bot_modal {
        // 弹窗打开时隐藏原生挂载矩形，避免宿主在壳层之后绘制并覆盖弹窗。
        out.agent_rect = None;
        out.editor_rect = None;
        out.tools_rect = None;
        draw_bot_modal(frame, p, fonts, state, modal, &mut out);
    }
    if let Some(modal) = &state.bot_sync_modal {
        out.agent_rect = None;
        out.editor_rect = None;
        out.tools_rect = None;
        out.hits.clear();
        draw_bot_sync_modal(frame, p, fonts, state, modal, &mut out);
    }
    out
}

pub(super) fn draw_mode_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    bounds: Rect,
    button: Rect,
    hovered: bool,
    returns_to_agent: bool,
) {
    draw_winc_button(frame, p, button, bounds, hovered, false);
    let center = (button.x + button.w * 0.5, button.y + button.h * 0.5);
    let color = if hovered { p.text } else { p.text_muted };
    let hint = if returns_to_agent {
        icons::sparkle(frame, center, color, button);
        "返回 Agent"
    } else {
        icons::code(frame, center, color, button);
        "切换到编辑器"
    };
    if hovered {
        let font = Font::ui(fonts.ui_small);
        let width = frame.measure(font, hint) + 16.0;
        let tooltip = Rect::new(
            (button.right() - width).max(bounds.x),
            button.bottom() + 4.0,
            width,
            24.0,
        );
        draw_surface(frame, tooltip, p.editor_bg, p.border, 4.0, bounds);
        frame.text(
            font,
            (tooltip.x + 8.0, fonts.ui_baseline(tooltip, fonts.ui_small)),
            hint,
            p.text,
            tooltip.intersect(bounds),
        );
    }
}

/// 左侧导航栏 Bot 卡片与收起态头像的聚合主状态（按展示优先级排序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BotNavStatus {
    Waiting,
    Failed,
    Running,
    Completed,
}

/// 聚合某个 Bot 的所有会话状态与未读完成状态，按 `waiting > failed > running > completed` 返回主状态。
fn bot_nav_status(
    bot_id: &str,
    sessions: &[ShellAgentSession],
    unread_bots: &BTreeSet<&str>,
) -> Option<BotNavStatus> {
    let mut waiting = false;
    let mut failed = false;
    let mut running = false;
    for s in sessions {
        if s.bot_id.as_deref() != Some(bot_id) {
            continue;
        }
        waiting |= s.waiting;
        failed |= s.failed;
        running |= s.running;
    }
    if waiting {
        Some(BotNavStatus::Waiting)
    } else if failed {
        Some(BotNavStatus::Failed)
    } else if running {
        Some(BotNavStatus::Running)
    } else if unread_bots.contains(bot_id) {
        Some(BotNavStatus::Completed)
    } else {
        None
    }
}

/// Worktree header status uses the same priority as Bot navigation status.
fn worktree_header_status(
    sessions: &[&ShellAgentSession],
    fallback_running: bool,
    completed: bool,
) -> Option<BotNavStatus> {
    if sessions.iter().any(|session| session.waiting) {
        Some(BotNavStatus::Waiting)
    } else if sessions.iter().any(|session| session.failed) {
        Some(BotNavStatus::Failed)
    } else if fallback_running || sessions.iter().any(|session| session.running) {
        Some(BotNavStatus::Running)
    } else if completed {
        Some(BotNavStatus::Completed)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_thread_row(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
    list: Rect,
    srow: Rect,
    s: &ShellAgentSession,
    is_active_s: bool,
) {
    if srow.bottom() >= list.y && srow.y <= list.bottom() {
        let shover = srow.contains(state.hover.0, state.hover.1);
        if is_active_s || shover {
            frame.rect_clipped(srow, RADIUS_ROW, p.hover, list);
        }
        if s.waiting {
            frame.rect_clipped(
                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                3.0,
                p.warning,
                list,
            );
        } else if s.running {
            frame.rect_clipped(
                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                3.0,
                p.accent,
                list,
            );
        } else if s.failed {
            frame.rect_clipped(
                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                3.0,
                p.error,
                list,
            );
        } else {
            let viewed = if s.bot_id.is_some() {
                state.viewed_bot_completions
            } else {
                state.viewed_completions
            };
            let seen = viewed.get(&(s.backend_key.to_owned(), s.id.clone()));
            let unread = s
                .completed_at
                .is_some_and(|done| seen.is_none_or(|seen| *seen < done));
            icons::check(
                frame,
                (srow.x + 9.0, srow.y + 12.0),
                8.5,
                if unread { p.git_added } else { p.text_dim },
                list,
            );
        }
        draw_client_icon(
            frame,
            s.backend_key,
            (srow.x + 28.0, srow.y + 12.0),
            13.0,
            if is_active_s { p.text } else { p.text_muted },
            list,
        );
        let show_close = shover || is_active_s;
        let right_pad = if show_close { 24.0 } else { 8.0 };
        let stitle = ellipsize(
            frame,
            &s.title,
            fonts.ui_small,
            (srow.w - right_pad - 42.0).max(16.0),
        );
        frame.text(
            Font::ui(fonts.ui_small),
            (srow.x + 41.0, fonts.ui_baseline(srow, fonts.ui_small)),
            &stitle,
            if is_active_s { p.text } else { p.text_muted },
            list,
        );
        push_hit(
            out,
            srow,
            list,
            HitTarget::SelectAgentSession {
                worktree: s.worktree.clone(),
                backend_key: s.backend_key.to_owned(),
                session_id: s.id.clone(),
            },
        );
        if show_close {
            let close_rect = Rect::new(srow.right() - 20.0, srow.y + 3.0, 18.0, 18.0);
            draw_tiny_icon(frame, p, close_rect, state.hover, list, |f, c, col, cl| {
                icons::close(f, c, 7.5, col, cl);
            });
            push_hit(
                out,
                close_rect,
                list,
                HitTarget::CloseAgentSession {
                    worktree: s.worktree.clone(),
                    backend_key: s.backend_key.to_owned(),
                    session_id: s.id.clone(),
                },
            );
        }
    }
}

struct NavTopGeometry {
    header: Rect,
    brand: Option<Rect>,
    inbox: Rect,
    badge: Option<Rect>,
    search: Option<Rect>,
    clear: Option<Rect>,
    list: Rect,
}

const NAV_INBOX_BADGE_OFFSET_X: f32 = 22.0;
const NAV_INBOX_BADGE_HEIGHT: f32 = 16.0;
const NAV_INBOX_BADGE_PAD_RIGHT: f32 = 4.0;
const NAV_BRAND_LOGO_SIZE: f32 = 18.0;

fn nav_top_geometry(
    nav: Rect,
    clip: Rect,
    pad: f32,
    controls_left_inset: f32,
    badge_w: f32,
    show_search: bool,
    has_query: bool,
) -> NavTopGeometry {
    let header = Rect::new(nav.x, nav.y, nav.w, TOP_BAR.min(nav.h));
    let inner_w = (clip.w - pad * 2.0).max(0.0);
    let btn_h = BUTTON_SMALL.min(header.h);
    let btn_y = header.y + (header.h - btn_h) * 0.5;
    let has_left_controls = controls_left_inset > header.x;
    let inbox_right = clip.right() - pad;
    let min_x = if has_left_controls {
        (controls_left_inset + 6.0).min(inbox_right)
    } else {
        clip.x + pad
    };
    let desired_inbox_w = if badge_w > 0.0 {
        NAV_INBOX_BADGE_OFFSET_X + badge_w + NAV_INBOX_BADGE_PAD_RIGHT
    } else {
        BUTTON_SMALL
    };
    let inbox_w = desired_inbox_w.min((inbox_right - min_x).max(0.0));
    let inbox = Rect::new((inbox_right - inbox_w).max(min_x), btn_y, inbox_w, btn_h);
    let badge = (badge_w > 0.0 && inbox_w >= NAV_INBOX_BADGE_OFFSET_X + badge_w).then(|| {
        Rect::new(
            inbox.x + NAV_INBOX_BADGE_OFFSET_X,
            inbox.y + (inbox.h - NAV_INBOX_BADGE_HEIGHT) * 0.5,
            badge_w,
            NAV_INBOX_BADGE_HEIGHT,
        )
    });
    let brand = (!has_left_controls)
        .then(|| {
            let w = (inbox.x - 6.0 - min_x).max(0.0);
            Rect::new(min_x, header.y, w, header.h)
        })
        .filter(|r| r.w > 0.0);
    let (search, clear, list_top) = if show_search {
        let search_rect = Rect::new(clip.x + pad, header.bottom() + 4.0, inner_w, 30.0);
        let clear_rect = has_query
            .then(|| Rect::new(search_rect.right() - 24.0, search_rect.y + 6.0, 18.0, 18.0));
        (Some(search_rect), clear_rect, search_rect.bottom() + 8.0)
    } else {
        (None, None, header.bottom() + 6.0)
    };
    let list = Rect::new(
        clip.x,
        list_top,
        clip.w,
        (clip.bottom() - list_top - 4.0).max(0.0),
    );
    NavTopGeometry {
        header,
        brand,
        inbox,
        badge,
        search,
        clear,
        list,
    }
}

fn inbox_badge_label(unread: usize) -> Option<String> {
    if unread == 0 {
        None
    } else if unread > 99 {
        Some("99+".to_owned())
    } else {
        Some(unread.to_string())
    }
}

fn draw_nav_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) -> Option<Rect> {
    let nav = state.layout.nav;
    let clip = nav.inset(1.0, 1.0);
    let pad = 10.0;
    let inner_w = (clip.w - pad * 2.0).max(0.0);
    let mut wt_picker_anchor = None;

    let search_text = state.search.text();
    let has_query = !search_text.is_empty();
    let show_search = state.search_open || has_query;
    let unread = state
        .snapshot
        .inbox
        .iter()
        .filter(|i| i.state == InboxState::Unread)
        .count();
    let badge_text = inbox_badge_label(unread);
    let badge_font = Font::ui(fonts.ui_small).bold();
    let badge_w = badge_text
        .as_deref()
        .map_or(0.0, |text| (frame.measure(badge_font, text) + 10.0).max(16.0));
    let top_geo = nav_top_geometry(
        nav,
        clip,
        pad,
        state.controls_left_inset,
        badge_w,
        show_search,
        has_query,
    );
    let header_clip = top_geo.header.intersect(clip);

    // 1. 顶部与中/右栏 TOP_BAR 对齐：左侧在无窗口控制按钮时展示轻量品牌标识，右侧常驻 Inbox 按钮 + 未读数字气泡。
    if let Some(brand_rect) = top_geo.brand {
        let brand_clip = brand_rect.intersect(header_clip);
        let logo_rect = Rect::new(
            brand_rect.x,
            brand_rect.y + (brand_rect.h - NAV_BRAND_LOGO_SIZE) * 0.5,
            NAV_BRAND_LOGO_SIZE,
            NAV_BRAND_LOGO_SIZE,
        );
        if brand_rect.w >= NAV_BRAND_LOGO_SIZE {
            draw_krabo_logo(frame, logo_rect, brand_clip);
        }
        let title_x = logo_rect.right() + 6.0;
        if title_x < brand_rect.right() {
            frame.text(
                Font::ui(fonts.ui).bold(),
                (title_x, fonts.ui_baseline(top_geo.header, fonts.ui)),
                crate::APP_TITLE,
                p.text,
                brand_clip,
            );
        }
    }

    let inbox_rect = top_geo.inbox;
    let inbox_active = state.view == MainView::Inbox;
    let inbox_hovered = inbox_rect.contains(state.hover.0, state.hover.1);
    if inbox_active {
        frame.rect_clipped(inbox_rect, RADIUS_ROW, p.selected_inactive, header_clip);
    } else if inbox_hovered {
        frame.rect_clipped(inbox_rect, RADIUS_ROW, p.hover, header_clip);
    }
    let inbox_fg = if inbox_active || inbox_hovered {
        p.text
    } else {
        p.text_muted
    };
    icons::bell(
        frame,
        (inbox_rect.x + 12.0, inbox_rect.y + inbox_rect.h * 0.5),
        inbox_fg,
        inbox_rect.intersect(header_clip),
    );
    if let (Some(badge_rect), Some(text)) = (top_geo.badge, badge_text.as_deref()) {
        let badge_clip = badge_rect.intersect(header_clip);
        frame.rect_clipped(badge_rect, badge_rect.h * 0.5, p.accent_fill, badge_clip);
        let tw = frame.measure(badge_font, text);
        frame.text(
            badge_font,
            (
                badge_rect.x + (badge_rect.w - tw) * 0.5,
                fonts.ui_baseline(badge_rect, fonts.ui_small),
            ),
            text,
            p.text_on_accent,
            badge_clip,
        );
    }
    push_top_hit(out, inbox_rect, HitTarget::SelectView(MainView::Inbox));

    // 按需展开的搜索框（默认收起不占高度；有查询内容时保持展开并显示清除按钮）
    if let Some(search_rect) = top_geo.search {
        let search_focused = state.focus == FocusTarget::Search;
        draw_surface(
            frame,
            search_rect,
            p.group_bg,
            if search_focused {
                p.accent.alpha(0.55)
            } else {
                p.border.alpha(0.18)
            },
            RADIUS_TAB,
            clip,
        );
        icons::magnifier(
            frame,
            (search_rect.x + 14.0, search_rect.y + search_rect.h * 0.5),
            p.text_dim,
            search_rect,
        );
        let text_clip = if has_query {
            Rect::new(
                search_rect.x,
                search_rect.y,
                (search_rect.w - 26.0).max(0.0),
                search_rect.h,
            )
        } else {
            search_rect
        };
        let s_baseline = fonts.ui_baseline(search_rect, fonts.ui);
        let sx = search_rect.x + 28.0;
        if !has_query && !(search_focused && state.ime_preedit.is_some()) {
            frame.text(
                Font::ui(fonts.ui),
                (sx, s_baseline),
                "搜索",
                p.text_dim,
                text_clip,
            );
            if search_focused {
                let caret = Rect::new(sx, search_rect.y + 8.0, 1.5, 14.0);
                frame.rect_clipped(caret, 0.0, p.accent, text_clip);
                out.ime_cursor = Some(caret);
            }
        } else {
            let _ = frame.text(
                Font::ui(fonts.ui),
                (sx, s_baseline),
                search_text,
                p.text,
                text_clip,
            );
            if search_focused {
                let mut cx = sx
                    + frame.measure(
                        Font::ui(fonts.ui),
                        &search_text[..state.search.caret().min(search_text.len())],
                    );
                if let Some(ime) = state.ime_preedit {
                    cx = frame.text(
                        Font::ui(fonts.ui),
                        (cx, s_baseline),
                        ime,
                        p.accent,
                        text_clip,
                    );
                }
                let caret = Rect::new(cx, search_rect.y + 8.0, 1.5, 14.0);
                frame.rect_clipped(caret, 0.0, p.accent, text_clip);
                out.ime_cursor = Some(caret);
            }
        }
        push_top_hit(out, search_rect, HitTarget::FocusSearch);
        if let Some(clear_rect) = top_geo.clear {
            draw_tiny_icon(
                frame,
                p,
                clear_rect,
                state.hover,
                search_rect,
                |f, c, col, cl| {
                    icons::close(f, c, 7.5, col, cl);
                },
            );
            push_top_hit(out, clear_rect, HitTarget::ClearSearch);
        }
    }

    // 滚动列表区
    let list = top_geo.list;
    let query = search_text.trim().to_ascii_lowercase();
    let mut y = list.y - state.nav_scroll;

    // 2. Bots 分区（收起时隐藏列表与操作按钮，同行显示 `>` 胶囊与 Bot 圆形缩略头像，点头像直达主会话）
    let bots_hdr = Rect::new(list.x + pad, y, inner_w, 26.0);
    if bots_hdr.bottom() + 24.0 >= list.y && bots_hdr.y <= list.bottom() {
        let title_w = frame.measure(Font::ui(fonts.ui_small).bold(), "Bots") + 6.0;
        let hdr_hovered = bots_hdr.contains(state.hover.0, state.hover.1);
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (
                bots_hdr.x + 2.0,
                fonts.ui_baseline(bots_hdr, fonts.ui_small),
            ),
            "Bots",
            if hdr_hovered { p.text } else { p.text_muted },
            list,
        );
        if state.bots_collapsed {
            // 整行点击展开 `Bots`；右侧 Bot 缩略头像后注册命中，优先切换至该 Bot 主工作区。
            push_hit(out, bots_hdr, list, HitTarget::ToggleBotsSection);
            let pill = Rect::new(bots_hdr.x + title_w + 4.0, bots_hdr.y + 3.0, 20.0, 20.0);
            frame.rect_clipped(
                pill,
                pill.h * 0.5,
                if pill.contains(state.hover.0, state.hover.1) {
                    p.hover
                } else {
                    p.selected_inactive
                },
                list,
            );
            icons::chevron(
                frame,
                (pill.x + pill.w * 0.5, pill.y + pill.h * 0.5),
                4.0,
                icons::Direction::Right,
                if hdr_hovered { p.text } else { p.text_muted },
                list,
            );

            let thumb = 22.0;
            let gap = 6.0;
            let start_x = pill.right() + 10.0;
            let max_x = bots_hdr.right() - 2.0;
            let mut tx = start_x;
            for bot in state.bots {
                if tx + thumb > max_x {
                    break;
                }
                let tr = Rect::new(tx, bots_hdr.y + (bots_hdr.h - thumb) * 0.5, thumb, thumb);
                let is_active_bot = state.view == MainView::Session
                    && state
                        .agent_sessions
                        .iter()
                        .any(|s| s.active && s.bot_id.as_deref() == Some(bot.id.as_str()));
                let thovered = tr.contains(state.hover.0, state.hover.1);
                if is_active_bot || thovered {
                    let ring = if is_active_bot { p.text } else { p.border };
                    frame.rect_clipped(tr, thumb * 0.5, ring, list);
                } else {
                    frame.rect_clipped(tr, thumb * 0.5, p.border.alpha(0.6), list);
                }
                let inner = tr.inset(1.5, 1.5);
                draw_bot_avatar(
                    frame,
                    p,
                    fonts,
                    &bot.name,
                    bot.avatar.as_deref(),
                    bot.color,
                    inner,
                    inner.h * 0.5,
                    fonts.ui_small,
                    list,
                );
                if bot.has_repository {
                    draw_repository_badge(frame, p, tr, true, list);
                }
                if let Some(status) =
                    bot_nav_status(&bot.id, state.agent_sessions, state.unread_bots)
                {
                    let dot_color = match status {
                        BotNavStatus::Waiting => p.warning,
                        BotNavStatus::Failed => p.error,
                        BotNavStatus::Running => {
                            out.nav_animating = true;
                            p.accent
                        }
                        BotNavStatus::Completed => p.git_added,
                    };
                    let badge_outer = Rect::new(tr.right() - 6.0, tr.y - 2.0, 8.0, 8.0);
                    let badge_inner = Rect::new(badge_outer.x + 1.0, badge_outer.y + 1.0, 6.0, 6.0);
                    frame.rect_clipped(badge_outer, 4.0, p.group_bg, list);
                    frame.rect_clipped(badge_inner, 3.0, dot_color, list);
                }
                push_hit(out, tr, list, HitTarget::OpenBot(bot.id.clone()));
                tx += thumb + gap;
            }
        } else {
            let title_rect = Rect::new(bots_hdr.x, bots_hdr.y, title_w, bots_hdr.h);
            push_hit(out, title_rect, list, HitTarget::ToggleBotsSection);

            let add_bot = Rect::new(bots_hdr.right() - 22.0, bots_hdr.y + 3.0, 20.0, 20.0);
            draw_tiny_icon(frame, p, add_bot, state.hover, list, |f, c, col, cl| {
                icons::plus(f, c, 9.0, col, cl);
            });
            push_hit(out, add_bot, list, HitTarget::AddBot);

            let search_btn = Rect::new(add_bot.x - 24.0, bots_hdr.y + 3.0, 20.0, 20.0);
            if show_search {
                let s_hovered = search_btn.contains(state.hover.0, state.hover.1);
                frame.rect_clipped(
                    search_btn,
                    RADIUS_ROW - 1.0,
                    if s_hovered {
                        p.hover
                    } else {
                        p.selected_inactive
                    },
                    list,
                );
                icons::magnifier(
                    frame,
                    (
                        search_btn.x + search_btn.w * 0.5,
                        search_btn.y + search_btn.h * 0.5,
                    ),
                    p.text,
                    list,
                );
            } else {
                draw_tiny_icon(frame, p, search_btn, state.hover, list, |f, c, col, cl| {
                    icons::magnifier(f, c, col, cl);
                });
            }
            push_hit(out, search_btn, list, HitTarget::ToggleSearch);

            let sync_btn = Rect::new(search_btn.x - 24.0, bots_hdr.y + 3.0, 20.0, 20.0);
            draw_tiny_icon(frame, p, sync_btn, state.hover, list, |f, c, col, cl| {
                icons::sync(f, c, col, cl);
            });
            push_hit(out, sync_btn, list, HitTarget::PickBotsRoot);
            // Inline hover hint: the shell has no tooltip layer, so label the icon in the header.
            if sync_btn.contains(state.hover.0, state.hover.1) {
                let hint = "Bot 同步设置";
                let hint_w = frame.measure(Font::ui(fonts.ui_small), hint) + 10.0;
                let hint_rect = Rect::new(sync_btn.x - 4.0 - hint_w, sync_btn.y, hint_w, 20.0);
                if hint_rect.x >= title_rect.right() {
                    draw_surface(frame, hint_rect, p.editor_bg, p.border, 4.0, list);
                    frame.text(
                        Font::ui(fonts.ui_small),
                        (
                            hint_rect.x + 5.0,
                            fonts.ui_baseline(hint_rect, fonts.ui_small),
                        ),
                        hint,
                        p.text_muted,
                        list,
                    );
                }
            }
        }
    }
    y += 30.0;

    let nav = Rect::new(list.x + pad, y, inner_w, TREE_ROW);
    let count = state
        .delivery_items
        .iter()
        .filter(|i| bot_overview::pending(i))
        .count();
    frame.text(
        Font::ui(fonts.ui_small).bold(),
        (nav.x + 6., fonts.ui_baseline(nav, fonts.ui_small)),
        &format!("总览   ·   {count} 待决"),
        p.text,
        list,
    );
    push_hit(out, nav, list, HitTarget::SelectView(MainView::Delivery));
    y += TREE_ROW;
    if !state.bots_collapsed {
        if state.bots.is_empty() {
            let hint = Rect::new(list.x + pad + 2.0, y, inner_w, TREE_ROW);
            if hint.bottom() >= list.y && hint.y <= list.bottom() {
                frame.text(
                    Font::ui(fonts.ui_small),
                    (hint.x, fonts.ui_baseline(hint, fonts.ui_small)),
                    "点击 + 新建 Bot（如小秘书）",
                    p.text_dim,
                    list,
                );
            }
            y += TREE_ROW;
        }
        for bot in state.bots {
            let bot_sessions = state
                .agent_sessions
                .iter()
                .filter(|s| s.bot_id.as_deref() == Some(bot.id.as_str()));
            let bot_match = query.is_empty()
                || bot.name.to_ascii_lowercase().contains(&query)
                || bot.preview.to_ascii_lowercase().contains(&query)
                || bot.backend.name().to_ascii_lowercase().contains(&query);
            let sessions: Vec<_> = bot_sessions
                .filter(|s| {
                    bot_match
                        || s.title.to_ascii_lowercase().contains(&query)
                        || s.backend_key.to_ascii_lowercase().contains(&query)
                })
                .collect();
            if !bot_match && sessions.is_empty() {
                continue;
            }
            let row = Rect::new(list.x + pad - 4.0, y, inner_w + 8.0, 44.0);
            if row.bottom() >= list.y && row.y <= list.bottom() {
                let hovered = row.contains(state.hover.0, state.hover.1);
                let is_active_bot = state.view == MainView::Session
                    && state
                        .agent_sessions
                        .iter()
                        .any(|s| s.active && s.bot_id.as_deref() == Some(bot.id.as_str()));
                if is_active_bot {
                    frame.rect_clipped(row, RADIUS_TAB, p.selected_inactive, list);
                } else if hovered {
                    frame.rect_clipped(row, RADIUS_TAB, p.hover, list);
                }
                // 圆角方形头像
                let avatar = Rect::new(row.x + 6.0, row.y + 6.0, 32.0, 32.0);
                draw_bot_avatar(
                    frame,
                    p,
                    fonts,
                    &bot.name,
                    bot.avatar.as_deref(),
                    bot.color,
                    avatar,
                    8.0,
                    fonts.ui,
                    list,
                );

                if bot.has_repository {
                    draw_repository_badge(frame, p, avatar, false, list);
                }
                // 右侧展开/收起箭头按钮（默认收起，点击才展开子会话列表）
                let arrow_rect = Rect::new(row.right() - 24.0, row.y + 12.0, 20.0, 20.0);
                let arrow_hovered = arrow_rect.contains(state.hover.0, state.hover.1);
                let status = bot_nav_status(&bot.id, state.agent_sessions, state.unread_bots);
                let open_count = state.open_items_by_bot.get(&bot.id).copied().unwrap_or(0);
                let mut right_reserve = 26.0;
                let mut badge_right = arrow_rect.x - 2.0;

                if let Some(status) = status {
                    let cx = badge_right - 8.0;
                    let cy = row.y + 22.0;
                    match status {
                        BotNavStatus::Waiting => {
                            frame.rect_clipped(
                                Rect::new(cx - 3.0, cy - 3.0, 6.0, 6.0),
                                3.0,
                                p.warning,
                                list,
                            );
                        }
                        BotNavStatus::Failed => {
                            frame.rect_clipped(
                                Rect::new(cx - 3.0, cy - 3.0, 6.0, 6.0),
                                3.0,
                                p.error,
                                list,
                            );
                        }
                        BotNavStatus::Running => {
                            icons::spinner(
                                frame,
                                (cx, cy),
                                4.5,
                                icons::spin_turn() * 0.5,
                                p.accent,
                                list,
                            );
                            out.nav_animating = true;
                        }
                        BotNavStatus::Completed => {
                            icons::check(frame, (cx, cy), 12.0, p.git_added, list);
                        }
                    }
                    badge_right -= 18.0;
                    right_reserve += 20.0;
                }

                if open_count > 0 {
                    let font_badge = Font::ui(fonts.ui_small).bold();
                    let label = open_count.to_string();
                    let bw = (frame.measure(font_badge, &label) + 10.0).max(18.0);
                    let badge = Rect::new(badge_right - bw, row.y + 14.0, bw, 16.0);
                    frame.rect_clipped(badge, 8.0, p.accent_fill.alpha(0.18), list);
                    let tw = frame.measure(font_badge, &label);
                    frame.text(
                        font_badge,
                        (
                            badge.x + (badge.w - tw) * 0.5,
                            fonts.ui_baseline(badge, fonts.ui_small),
                        ),
                        &label,
                        p.accent,
                        list,
                    );
                    right_reserve += bw + 4.0;
                }

                let name = ellipsize(
                    frame,
                    &bot.name,
                    fonts.ui,
                    (row.w - right_reserve - 54.0).max(20.0),
                );
                frame.text(
                    Font::ui(fonts.ui),
                    (avatar.right() + 10.0, row.y + 17.0),
                    &name,
                    p.text,
                    list,
                );
                draw_client_icon(
                    frame,
                    bot.backend.key(),
                    (avatar.right() + 16.0, row.y + 30.0),
                    11.0,
                    p.text_muted,
                    list,
                );
                let preview = ellipsize(
                    frame,
                    &bot.preview,
                    fonts.ui_small,
                    (row.w - right_reserve - 70.0).max(20.0),
                );
                frame.text(
                    Font::ui(fonts.ui_small),
                    (avatar.right() + 26.0, row.y + 34.0),
                    &preview,
                    p.text_muted,
                    list,
                );

                // 直接点击 Bot 卡片进入该 Bot 的主工作区
                push_hit(out, row, list, HitTarget::OpenBot(bot.id.clone()));

                // 箭头按钮后注册命中，优先于整卡点击；删除/重命名等操作收进右键菜单
                if arrow_hovered {
                    frame.rect_clipped(arrow_rect, RADIUS_ROW, p.hover, list);
                }
                icons::chevron(
                    frame,
                    (
                        arrow_rect.x + arrow_rect.w * 0.5,
                        arrow_rect.y + arrow_rect.h * 0.5,
                    ),
                    4.0,
                    if bot.collapsed {
                        icons::Direction::Right
                    } else {
                        icons::Direction::Down
                    },
                    if arrow_hovered || is_active_bot {
                        p.text
                    } else {
                        p.text_muted
                    },
                    list,
                );
                push_hit(out, arrow_rect, list, HitTarget::ToggleBot(bot.id.clone()));
            }
            y += 46.0;

            if !bot.collapsed || !query.is_empty() {
                for s in sessions {
                    let srow = Rect::new(row.x + 8.0, y, (row.w - 16.0).max(20.0), 24.0);
                    draw_thread_row(
                        frame,
                        p,
                        fonts,
                        state,
                        out,
                        list,
                        srow,
                        s,
                        state.view == MainView::Session && s.active,
                    );
                    y += 26.0;
                }
            }
        }
    }

    // 极淡水平分隔线（与截图一致）
    y += 8.0;
    if y >= list.y && y <= list.bottom() {
        frame.rect_clipped(
            Rect::new(list.x + 4.0, y, (list.w - 8.0).max(0.0), 1.0),
            0.0,
            p.border.alpha(0.32),
            list,
        );
    }
    y += 12.0;

    // 2.5 临时项目（外部文件）分区：仅在拖入或右键打开外部文件后出现，不写入持久化项目列表。
    if let Some(ext) = state.external_workspace {
        let active_ext = state.right_mode == crate::layout::RightPaneMode::ExternalEditor;
        let hdr = Rect::new(list.x + pad, y, inner_w, 26.0);
        if hdr.bottom() >= list.y && hdr.y <= list.bottom() {
            let hovered = hdr.contains(state.hover.0, state.hover.1);
            if active_ext {
                frame.rect_clipped(hdr, RADIUS_TAB, p.selected_inactive, list);
            } else if hovered {
                frame.rect_clipped(hdr, RADIUS_TAB, p.hover, list);
            }
            push_hit(out, hdr, list, HitTarget::SelectExternalWorkspace);

            let chev_rect = Rect::new(hdr.x + 2.0, hdr.y + 3.0, 18.0, 20.0);
            draw_tiny_icon(frame, p, chev_rect, state.hover, list, |f, c, col, cl| {
                icons::chevron(
                    f,
                    c,
                    7.0,
                    if ext.collapsed {
                        icons::Direction::Right
                    } else {
                        icons::Direction::Down
                    },
                    col,
                    cl,
                );
            });
            push_hit(out, chev_rect, list, HitTarget::ToggleExternalWorkspace);

            let badge_label = "临时";
            let badge_w = frame.measure(Font::ui(fonts.ui_small), badge_label) + 8.0;
            let close_rect = Rect::new(hdr.right() - 21.0, hdr.y + 3.0, 18.0, 20.0);
            let title_x = chev_rect.right() + 2.0;
            let max_title_w = (close_rect.x - badge_w - 10.0 - title_x).max(20.0);
            let title = ellipsize(frame, "外部文件", fonts.ui_small, max_title_w);
            let title_w = frame.measure(Font::ui(fonts.ui_small).bold(), &title);
            frame.text(
                Font::ui(fonts.ui_small).bold(),
                (title_x, fonts.ui_baseline(hdr, fonts.ui_small)),
                &title,
                if active_ext || hovered {
                    p.text
                } else {
                    p.text_muted
                },
                list,
            );
            let badge_rect = Rect::new(
                (title_x + title_w.min(max_title_w) + 6.0).min(close_rect.x - badge_w - 4.0),
                hdr.y + 5.0,
                badge_w,
                16.0,
            );
            frame.rect_clipped(badge_rect, 4.0, p.accent.alpha(0.16), list);
            frame.text(
                Font::ui(fonts.ui_small - 1.0),
                (
                    badge_rect.x + 4.0,
                    fonts.ui_baseline(badge_rect, fonts.ui_small - 1.0),
                ),
                badge_label,
                p.accent,
                list,
            );
            if hovered || active_ext {
                draw_tiny_icon(frame, p, close_rect, state.hover, list, |f, c, col, cl| {
                    icons::close(f, c, 9.0, col, cl);
                });
                push_hit(out, close_rect, list, HitTarget::CloseExternalWorkspace);
            }
        }
        y += 28.0;

        if !ext.collapsed {
            for file in &ext.files {
                let row = Rect::new(list.x + pad + 6.0, y, (inner_w - 6.0).max(20.0), 24.0);
                if row.bottom() >= list.y && row.y <= list.bottom() {
                    let row_hovered = row.contains(state.hover.0, state.hover.1);
                    let is_active_file = active_ext
                        && ext
                            .active_file
                            .as_deref()
                            .is_some_and(|a| crate::external_paths_equal(a, file));
                    if is_active_file {
                        frame.rect_clipped(row, RADIUS_TAB, p.hover, list);
                    } else if row_hovered {
                        frame.rect_clipped(row, RADIUS_TAB, p.hover.alpha(0.7), list);
                    }
                    push_hit(out, row, list, HitTarget::OpenExternalFile(file.clone()));

                    let close_btn = Rect::new(row.right() - 20.0, row.y + 3.0, 18.0, 18.0);
                    let file_name = file.file_name().map_or_else(
                        || file.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                    let text_max = if row_hovered || is_active_file {
                        (close_btn.x - row.x - 10.0).max(20.0)
                    } else {
                        (row.w - 14.0).max(20.0)
                    };
                    let shown = ellipsize(frame, &file_name, fonts.ui_small, text_max);
                    frame.text(
                        Font::ui(fonts.ui_small),
                        (row.x + 8.0, fonts.ui_baseline(row, fonts.ui_small)),
                        &shown,
                        if is_active_file { p.text } else { p.text_muted },
                        list,
                    );
                    if row_hovered || is_active_file {
                        draw_tiny_icon(frame, p, close_btn, state.hover, list, |f, c, col, cl| {
                            icons::close(f, c, 8.0, col, cl);
                        });
                        push_hit(
                            out,
                            close_btn,
                            list,
                            HitTarget::CloseExternalFile(file.clone()),
                        );
                    }
                }
                y += 26.0;
            }
        }
        y += 6.0;
        if y >= list.y && y <= list.bottom() {
            frame.rect_clipped(
                Rect::new(list.x + 4.0, y, (list.w - 8.0).max(0.0), 1.0),
                0.0,
                p.border.alpha(0.32),
                list,
            );
        }
        y += 10.0;
    }

    // 3. 项目分区（可整体收起；每个项目点击标题行即可收起/展开其工作树卡片）
    let proj_hdr = Rect::new(list.x + pad, y, inner_w, 24.0);
    if proj_hdr.bottom() >= list.y && proj_hdr.y <= list.bottom() {
        let title_w = frame.measure(Font::ui(fonts.ui_small).bold(), "项目") + 10.0;
        let title_rect = Rect::new(proj_hdr.x, proj_hdr.y, title_w, proj_hdr.h);
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (
                proj_hdr.x + 2.0,
                fonts.ui_baseline(proj_hdr, fonts.ui_small),
            ),
            "项目",
            if proj_hdr.contains(state.hover.0, state.hover.1) {
                p.text
            } else {
                p.text_muted
            },
            list,
        );
        push_hit(out, title_rect, list, HitTarget::ToggleProjectsSection);

        let add_proj = Rect::new(proj_hdr.right() - 22.0, proj_hdr.y + 2.0, 20.0, 20.0);
        draw_tiny_icon(frame, p, add_proj, state.hover, list, |f, c, col, cl| {
            icons::plus(f, c, 9.0, col, cl);
        });
        push_hit(out, add_proj, list, HitTarget::AddProject);
    }
    y += 30.0;

    if !state.projects_collapsed {
        if state.snapshot.projects.is_empty() {
            let hint = Rect::new(list.x + pad + 2.0, y, inner_w, TREE_ROW);
            if hint.bottom() >= list.y && hint.y <= list.bottom() {
                frame.text(
                    Font::ui(fonts.ui_small),
                    (hint.x, fonts.ui_baseline(hint, fonts.ui_small)),
                    "点击右侧 + 添加项目",
                    p.text_dim,
                    list,
                );
            }
            y += TREE_ROW + 6.0;
        } else {
            let project_slots =
                resolve_project_badge_colors(&state.snapshot.projects, p.badges.len());
            for (proj_idx, proj) in state.snapshot.projects.iter().enumerate() {
                let is_home = proj.name.eq_ignore_ascii_case("home");
                let wts = state
                    .snapshot
                    .worktrees
                    .get(&proj.root)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let session_matches_proj = |s: &ShellAgentSession| {
                    s.title.to_ascii_lowercase().contains(&query)
                        || s.backend_key.to_ascii_lowercase().contains(&query)
                };
                let proj_match = query.is_empty()
                    || proj.name.to_ascii_lowercase().contains(&query)
                    || wts.iter().any(|w| {
                        w.branch
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(&query)
                    })
                    || state.agent_sessions.iter().any(|s| {
                        s.bot_id.is_none()
                            && wts.iter().any(|w| w.path == s.worktree)
                            && session_matches_proj(s)
                    })
                    || state.snapshot.sessions.iter().any(|s| {
                        s.project_root == proj.root && s.title.to_ascii_lowercase().contains(&query)
                    });
                if !proj_match {
                    continue;
                }

                let collapsed = query.is_empty()
                    && state
                        .collapsed_projects
                        .iter()
                        .any(|p| same_path(p, &proj.root));
                let proj_row = Rect::new(list.x + pad - 2.0, y, inner_w + 4.0, 28.0);
                if proj_row.bottom() >= list.y && proj_row.y <= list.bottom() {
                    let hovered = proj_row.contains(state.hover.0, state.hover.1);
                    if hovered {
                        frame.rect_clipped(proj_row, RADIUS_ROW, p.hover, list);
                    }
                    // 项目小圆角徽章（或 Home 小房子图标）
                    let label_x = if is_home {
                        draw_home_icon(
                            frame,
                            (proj_row.x + 12.0, proj_row.y + proj_row.h * 0.5),
                            p.text_muted,
                            list,
                        );
                        proj_row.x + 26.0
                    } else {
                        let badge = Rect::new(proj_row.x + 3.0, proj_row.y + 4.0, 20.0, 20.0);
                        let (bg, fg) = p.badges[project_slots[proj_idx] % p.badges.len()];
                        frame.rect_clipped(badge, 5.0, bg, list);
                        let mono = project_monogram(&proj.name);
                        let mw = frame.measure(Font::ui(9.0).bold(), &mono);
                        frame.text(
                            Font::ui(9.0).bold(),
                            (
                                badge.x + (badge.w - mw) * 0.5,
                                fonts.ui_baseline(badge, 9.0),
                            ),
                            &mono,
                            fg,
                            list,
                        );
                        badge.right() + 8.0
                    };
                    let name_w = frame.measure(Font::ui(fonts.ui).bold(), &proj.name);
                    let max_nw = (proj_row.right() - label_x - 56.0).max(20.0);
                    let name = ellipsize(frame, &proj.name, fonts.ui, max_nw);
                    frame.text(
                        Font::ui(fonts.ui).bold(),
                        (label_x, fonts.ui_baseline(proj_row, fonts.ui)),
                        &name,
                        p.text,
                        list,
                    );
                    if !is_home {
                        let wt_ic_x =
                            (label_x + name_w.min(max_nw) + 12.0).min(proj_row.right() - 48.0);
                        icons::worktree_small(
                            frame,
                            (wt_ic_x, proj_row.y + proj_row.h * 0.5),
                            p.text_dim,
                            list,
                        );
                    }
                    push_hit(
                        out,
                        proj_row,
                        list,
                        HitTarget::ToggleProject(proj.root.clone()),
                    );

                    if hovered
                        || state.wt_input_project == Some(&proj.root)
                        || state.wt_menu_project == Some(&proj.root)
                    {
                        let add_wt =
                            Rect::new(proj_row.right() - 22.0, proj_row.y + 4.0, 20.0, 20.0);
                        draw_tiny_icon(frame, p, add_wt, state.hover, list, |f, c, col, cl| {
                            icons::plus(f, c, 9.0, col, cl);
                        });
                        push_hit(
                            out,
                            add_wt,
                            list,
                            HitTarget::ToggleWorktreeInput(proj.root.clone()),
                        );

                        let more_rect = Rect::new(add_wt.x - 21.0, proj_row.y + 4.0, 20.0, 20.0);
                        let more_on = state.wt_menu_project == Some(&proj.root);
                        draw_winc_button(
                            frame,
                            p,
                            more_rect,
                            list,
                            more_rect.contains(state.hover.0, state.hover.1),
                            more_on,
                        );
                        let mcx = more_rect.x + more_rect.w * 0.5;
                        let mcy = more_rect.y + more_rect.h * 0.5;
                        let mcol = if more_on || more_rect.contains(state.hover.0, state.hover.1) {
                            p.text
                        } else {
                            p.text_muted
                        };
                        for dx in [-4.0_f32, 0.0, 4.0] {
                            frame.rect_clipped(
                                Rect::new(mcx + dx - 1.0, mcy - 1.0, 2.2, 2.2),
                                1.1,
                                mcol,
                                list,
                            );
                        }
                        push_hit(
                            out,
                            more_rect,
                            list,
                            HitTarget::ToggleWorktreeMenu(proj.root.clone()),
                        );

                        let chev_rect = Rect::new(more_rect.x - 21.0, proj_row.y + 4.0, 20.0, 20.0);
                        draw_tiny_icon(frame, p, chev_rect, state.hover, list, |f, c, col, cl| {
                            icons::chevron(
                                f,
                                c,
                                7.0,
                                if collapsed {
                                    icons::Direction::Right
                                } else {
                                    icons::Direction::Down
                                },
                                col,
                                cl,
                            );
                        });
                        push_hit(
                            out,
                            chev_rect,
                            list,
                            HitTarget::ToggleProject(proj.root.clone()),
                        );
                    } else if wts.len() > 1 {
                        // 即使未悬停，如果存在隐藏工作区也给出极淡的 `···` 指示，方便用户找到显隐入口。
                        let vis_count =
                            state.visible_worktrees.get(&proj.root).map_or(1, |list_v| {
                                wts.iter()
                                    .filter(|w| list_v.iter().any(|p| p == &w.path))
                                    .count()
                            });
                        if vis_count < wts.len() {
                            let more_rect =
                                Rect::new(proj_row.right() - 22.0, proj_row.y + 4.0, 20.0, 20.0);
                            let mcx = more_rect.x + more_rect.w * 0.5;
                            let mcy = more_rect.y + more_rect.h * 0.5;
                            for dx in [-4.0_f32, 0.0, 4.0] {
                                frame.rect_clipped(
                                    Rect::new(mcx + dx - 1.0, mcy - 1.0, 2.2, 2.2),
                                    1.1,
                                    p.text_dim,
                                    list,
                                );
                            }
                            push_hit(
                                out,
                                more_rect,
                                list,
                                HitTarget::ToggleWorktreeMenu(proj.root.clone()),
                            );
                        }
                    }
                }
                y += 32.0;

                // `···` 工作区显隐管理弹层（列出项目下全部工作树，支持勾选显示/隐藏，并配置默认派工客户端）
                if state.wt_menu_project == Some(&proj.root) {
                    let row_count = wts.len().max(1);
                    let default_section_h = 56.0;
                    let menu_h = 26.0 + row_count as f32 * 26.0 + default_section_h;
                    let menu_rect = Rect::new(list.x + pad, y, inner_w, menu_h);
                    if menu_rect.bottom() >= list.y && menu_rect.y <= list.bottom() {
                        draw_winc_surface(
                            frame,
                            menu_rect,
                            p.popup_bg,
                            p.popup_border,
                            RADIUS_POPUP,
                            list,
                        );
                        let vis_set = state.visible_worktrees.get(&proj.root);
                        let vis_count = if wts.is_empty() {
                            1
                        } else {
                            vis_set.map_or(1, |list_v| {
                                wts.iter()
                                    .filter(|w| list_v.iter().any(|p| p == &w.path))
                                    .count()
                            })
                        };
                        let hdr_txt = format!("显示工作区 ({vis_count}/{})", wts.len().max(1));
                        frame.text(
                            Font::ui(fonts.ui_small).bold(),
                            (menu_rect.x + 10.0, menu_rect.y + 17.0),
                            &hdr_txt,
                            p.text_muted,
                            list,
                        );
                        let rf = Rect::new(menu_rect.right() - 24.0, menu_rect.y + 4.0, 18.0, 18.0);
                        draw_tiny_icon(frame, p, rf, state.hover, list, |f, c, col, cl| {
                            icons::refresh(f, c, col, cl);
                        });
                        push_hit(
                            out,
                            rf,
                            list,
                            HitTarget::RefreshWorktrees(proj.root.clone()),
                        );

                        let mut my = menu_rect.y + 26.0;
                        if wts.is_empty() {
                            frame.text(
                                Font::ui(fonts.ui_small),
                                (menu_rect.x + 10.0, my + 16.0),
                                "暂无附加工作树",
                                p.text_dim,
                                list,
                            );
                            my += 26.0;
                        } else {
                            for wt in wts {
                                let checked = vis_set.map_or(wt.path == proj.root, |list_v| {
                                    list_v.iter().any(|p| p == &wt.path)
                                });
                                let mrow = Rect::new(
                                    menu_rect.x + 6.0,
                                    my,
                                    (menu_rect.w - 12.0).max(20.0),
                                    24.0,
                                );
                                draw_winc_button(
                                    frame,
                                    p,
                                    mrow,
                                    list,
                                    mrow.contains(state.hover.0, state.hover.1),
                                    false,
                                );
                                if checked {
                                    icons::done(
                                        frame,
                                        (mrow.x + 11.0, mrow.y + mrow.h * 0.5),
                                        p.accent,
                                        list,
                                    );
                                }
                                let label = wt
                                    .branch
                                    .as_deref()
                                    .or_else(|| wt.path.file_name().and_then(|s| s.to_str()))
                                    .unwrap_or("worktree");
                                let text = ellipsize(
                                    frame,
                                    label,
                                    fonts.ui_small,
                                    (mrow.w - 28.0).max(20.0),
                                );
                                frame.text(
                                    Font::ui(fonts.ui_small),
                                    (mrow.x + 24.0, fonts.ui_baseline(mrow, fonts.ui_small)),
                                    &text,
                                    if checked { p.text } else { p.text_muted },
                                    list,
                                );
                                push_hit(
                                    out,
                                    mrow,
                                    list,
                                    HitTarget::ToggleWorktreeVisibility(
                                        proj.root.clone(),
                                        wt.path.clone(),
                                    ),
                                );
                                my += 26.0;
                            }
                        }

                        // 默认派工客户端配置（优先于来源 Bot 的默认客户端）
                        let sep_y = my + 3.0;
                        frame.rect_clipped(
                            Rect::new(
                                menu_rect.x + 8.0,
                                sep_y,
                                (menu_rect.w - 16.0).max(8.0),
                                1.0,
                            ),
                            0.0,
                            p.border.alpha(0.45),
                            list,
                        );
                        let lbl_y = sep_y + 15.0;
                        let selected_label = proj.backend.map_or("跟随 Bot", Backend::name);
                        let default_hdr = format!("默认客户端：{selected_label}");
                        let default_hdr = ellipsize(
                            frame,
                            &default_hdr,
                            fonts.ui_small,
                            (menu_rect.w - 20.0).max(20.0),
                        );
                        frame.text(
                            Font::ui(fonts.ui_small),
                            (menu_rect.x + 10.0, lbl_y),
                            &default_hdr,
                            p.text_muted,
                            list,
                        );
                        let pill_y = sep_y + 21.0;
                        let pill_h = 24.0;
                        let pill_gap = 4.0;
                        let total_w = (menu_rect.w - 16.0).max(40.0);
                        let pill_w = (total_w - pill_gap * 4.0) / 5.0;
                        let opts: [Option<Backend>; 5] = [
                            None,
                            Some(state.client_order[0]),
                            Some(state.client_order[1]),
                            Some(state.client_order[2]),
                            Some(state.client_order[3]),
                        ];
                        for (i, opt) in opts.into_iter().enumerate() {
                            let r = Rect::new(
                                menu_rect.x + 8.0 + i as f32 * (pill_w + pill_gap),
                                pill_y,
                                pill_w,
                                pill_h,
                            );
                            let active = proj.backend == opt;
                            let hovered = r.contains(state.hover.0, state.hover.1);
                            let bg = if active {
                                p.selected_inactive
                            } else if hovered {
                                p.hover
                            } else {
                                p.group_bg
                            };
                            let edge = if active {
                                p.accent.alpha(0.75)
                            } else {
                                p.border.alpha(0.45)
                            };
                            draw_surface(frame, r, bg, edge, RADIUS_ROW, list);
                            let fg = if active { p.text } else { p.text_muted };
                            if let Some(backend) = opt {
                                draw_client_icon(
                                    frame,
                                    backend.key(),
                                    (r.x + r.w * 0.5, r.y + r.h * 0.5),
                                    12.0,
                                    fg,
                                    r,
                                );
                            } else {
                                let label = "Bot";
                                let tw = frame.measure(Font::ui(fonts.ui_small), label);
                                frame.text(
                                    Font::ui(fonts.ui_small),
                                    (
                                        r.x + (r.w - tw) * 0.5,
                                        fonts.ui_baseline(r, fonts.ui_small),
                                    ),
                                    label,
                                    fg,
                                    r,
                                );
                            }
                            push_hit(
                                out,
                                r,
                                list,
                                HitTarget::SetProjectBackend {
                                    repo: proj.root.clone(),
                                    backend: opt,
                                },
                            );
                        }
                    }
                    y += menu_h + 6.0;
                }

                if collapsed {
                    continue;
                }

                // 按需展开的内联分支输入框
                if state.wt_input_project == Some(&proj.root) {
                    let row_x = list.x + pad;
                    let input_rect = Rect::new(row_x, y, (inner_w - 30.0).max(30.0), 24.0);
                    let ok_rect = Rect::new(input_rect.right() + 4.0, y, 26.0, 24.0);
                    if input_rect.bottom() >= list.y && input_rect.y <= list.bottom() {
                        let focused = state.focus == FocusTarget::WorktreeBranch;
                        let caret = draw_text_field_single(
                            frame,
                            p,
                            fonts,
                            input_rect,
                            state.wt_branch,
                            "新分支名",
                            focused,
                            if focused { state.ime_preedit } else { None },
                            list,
                        );
                        if focused {
                            out.ime_cursor = caret;
                        }
                        draw_pill_button(frame, p, fonts, ok_rect, "+", true, state.hover, list);
                        push_hit(out, input_rect, list, HitTarget::FocusWorktreeInput);
                        push_hit(
                            out,
                            ok_rect,
                            list,
                            HitTarget::CreateWorktree(proj.root.clone()),
                        );
                    }
                    y += 30.0;
                }

                // 严格遵守 `···`（「显示工作区」）保存的显隐与顺序，不再强制回显已隐藏的工作区。
                let vis_order = state.visible_worktrees.get(&proj.root);
                let worktree_items: Vec<(PathBuf, String, bool)> = if wts.is_empty() {
                    vec![(proj.root.clone(), proj.name.clone(), true)]
                } else if let Some(order) = vis_order {
                    let mut out_items = Vec::new();
                    for path in order {
                        if let Some(wt) = wts.iter().find(|w| &w.path == path) {
                            let is_main = wt.path == proj.root;
                            let title = wt
                                .branch
                                .as_deref()
                                .or_else(|| wt.path.file_name().and_then(|s| s.to_str()))
                                .unwrap_or("workspace")
                                .to_owned();
                            out_items.push((wt.path.clone(), title, is_main));
                        }
                    }
                    out_items
                } else {
                    wts.iter()
                        .filter(|wt| wt.path == proj.root)
                        .map(|wt| {
                            let is_main = wt.path == proj.root;
                            let title = wt
                                .branch
                                .as_deref()
                                .or_else(|| wt.path.file_name().and_then(|s| s.to_str()))
                                .unwrap_or("workspace")
                                .to_owned();
                            (wt.path.clone(), title, is_main)
                        })
                        .collect()
                };

                for (wt_path, wt_title, is_main) in worktree_items {
                    let wt_name_match = query.is_empty()
                        || proj.name.to_ascii_lowercase().contains(&query)
                        || wt_title.to_ascii_lowercase().contains(&query);
                    let real_sessions: Vec<&ShellAgentSession> = if state.mount_real_agent {
                        state
                            .agent_sessions
                            .iter()
                            .filter(|s| {
                                s.bot_id.is_none()
                                    && same_path(&s.worktree, &wt_path)
                                    && (wt_name_match
                                        || s.title.to_ascii_lowercase().contains(&query)
                                        || s.backend_key.to_ascii_lowercase().contains(&query))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    if !wt_name_match && real_sessions.is_empty() {
                        continue;
                    }
                    let wt_sessions: Vec<&SessionRecord> = if real_sessions.is_empty() {
                        state
                            .snapshot
                            .sessions
                            .iter()
                            .filter(|s| same_path(&s.worktree_path, &wt_path))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let session_count = if !real_sessions.is_empty() {
                        real_sessions.len()
                    } else {
                        wt_sessions.len()
                    };
                    let active_wt = state.active_worktree == Some(wt_path.as_path());
                    let expanded = (state
                        .expanded_worktrees
                        .iter()
                        .any(|p| same_path(p, &wt_path))
                        || !query.is_empty())
                        && session_count > 0;
                    let card_h = if expanded {
                        30.0 + session_count as f32 * 26.0 + 4.0
                    } else {
                        42.0
                    };
                    let card = Rect::new(list.x + pad - 2.0, y, inner_w + 4.0, card_h);
                    let header_card =
                        Rect::new(card.x, card.y, card.w, if expanded { 30.0 } else { card_h });
                    if card.bottom() >= list.y && card.y <= list.bottom() {
                        let hovered = card.contains(state.hover.0, state.hover.1);
                        if active_wt {
                            // 对齐 Orca 风格：选中工作区使用克制的中性灰底色，无强调色描边。
                            frame.rect_clipped(card, RADIUS_TAB, p.selected_inactive, list);
                        } else {
                            // 未选中工作区保持极淡近乎透明背景，悬停时整张卡片（含展开的会话）显示柔和灰底。
                            frame.rect_clipped(card, RADIUS_TAB, p.group_bg.alpha(0.04), list);
                            if hovered {
                                frame.rect_clipped(card, RADIUS_TAB, p.hover, list);
                            }
                        }

                        // 先注册整张工作区头部卡片命中（后续的展开箭头、会话图标和操作按钮优先级更高）。
                        push_hit(
                            out,
                            header_card,
                            list,
                            HitTarget::SelectWorktree(proj.root.clone(), wt_path.clone()),
                        );

                        let picker_for_this = state.wt_client_picker.is_some_and(|(repo, wt)| {
                            repo == proj.root.as_path() && wt == wt_path.as_path()
                        });
                        let show_actions = hovered || picker_for_this;
                        let status = worktree_header_status(
                            &real_sessions,
                            wt_sessions
                                .iter()
                                .any(|session| session.status == SessionStatus::Running),
                            state.unread_worktrees.contains(wt_path.as_path()),
                        );
                        let actions_on_top = expanded && show_actions;
                        let actions_w = if !actions_on_top {
                            0.0
                        } else if is_main {
                            28.0
                        } else {
                            48.0
                        };
                        let status_right = card.right() - actions_w;
                        let right_reserve = if status.is_some() || actions_on_top {
                            let mut width = actions_w;
                            if let Some(status) = status {
                                let center = (status_right - 13.0, card.y + 14.0);
                                match status {
                                    BotNavStatus::Waiting | BotNavStatus::Failed => {
                                        frame.rect_clipped(
                                            Rect::new(center.0 - 3.0, center.1 - 3.0, 6.0, 6.0),
                                            3.0,
                                            if status == BotNavStatus::Waiting {
                                                p.warning
                                            } else {
                                                p.error
                                            },
                                            list,
                                        );
                                    }
                                    BotNavStatus::Running => {
                                        if card.y + 20.0 >= list.y && card.y + 8.0 <= list.bottom()
                                        {
                                            icons::spinner(
                                                frame,
                                                center,
                                                4.5,
                                                icons::spin_turn() * 0.5,
                                                p.accent,
                                                list,
                                            );
                                            out.nav_animating = true;
                                        }
                                    }
                                    BotNavStatus::Completed => {
                                        icons::check(frame, center, 12.0, p.git_added, list);
                                    }
                                }
                                width += 20.0;
                            }
                            width
                        } else {
                            let latest_ts = wt_sessions
                                .iter()
                                .map(|s| s.updated_at)
                                .max()
                                .unwrap_or(proj.last_opened_at);
                            let time_txt = format_relative_time(latest_ts, state.now_secs);
                            let tw = frame.measure(Font::ui(fonts.ui_small), &time_txt);
                            frame.text(
                                Font::ui(fonts.ui_small),
                                (card.right() - tw - 10.0, card.y + 17.0),
                                &time_txt,
                                p.text_dim,
                                list,
                            );
                            tw + 14.0
                        };

                        let is_temp =
                            !is_main && state.temp_worktrees.iter().any(|p| same_path(p, &wt_path));
                        let source_bot = state
                            .temp_worktree_bots
                            .iter()
                            .find(|(path, _)| same_path(path, &wt_path))
                            .map(|(_, bot)| bot)
                            .filter(|bot| !bot.trim().is_empty());
                        let temp_badge_label = if source_bot.is_some() {
                            "bot"
                        } else {
                            "临时"
                        };
                        let temp_badge_w = if is_temp {
                            frame.measure(Font::ui(fonts.ui_small), temp_badge_label) + 8.0
                        } else {
                            0.0
                        };
                        let temp_space = if is_temp { temp_badge_w + 6.0 } else { 0.0 };
                        let title_x = card.x + 12.0;
                        let home_space = if is_main { 18.0 } else { 0.0 };
                        let chev_space = if session_count > 0 { 22.0 } else { 0.0 };
                        let max_tw =
                            (card.w - right_reserve - home_space - temp_space - chev_space - 20.0)
                                .max(20.0);
                        let text = ellipsize(frame, &wt_title, fonts.ui, max_tw);
                        let mut after_title_x = frame.text(
                            Font::ui(fonts.ui),
                            (title_x, card.y + 17.0),
                            &text,
                            if active_wt { p.text } else { p.text_muted },
                            list,
                        );
                        if is_main {
                            draw_home_icon(
                                frame,
                                (after_title_x + 10.0, card.y + 12.0),
                                p.text_dim,
                                list,
                            );
                            after_title_x += 18.0;
                        }
                        if is_temp {
                            let badge =
                                Rect::new(after_title_x + 6.0, card.y + 5.0, temp_badge_w, 16.0);
                            let color = if source_bot.is_some() {
                                p.accent
                            } else {
                                p.warning
                            };
                            let alpha = if source_bot.is_some()
                                && badge.contains(state.hover.0, state.hover.1)
                            {
                                0.24
                            } else {
                                0.14
                            };
                            frame.rect_clipped(badge, 4.0, color.alpha(alpha), list);
                            if let Some(bot_id) = source_bot {
                                push_hit(
                                    out,
                                    badge,
                                    list,
                                    HitTarget::OpenDispatchBot {
                                        bot_id: bot_id.clone(),
                                        worktree: wt_path.clone(),
                                    },
                                );
                            }
                            frame.text(
                                Font::ui(fonts.ui_small),
                                (badge.x + 4.0, badge.y + 11.5),
                                temp_badge_label,
                                color,
                                list,
                            );
                            after_title_x = badge.right();
                        }

                        // 展开/收起箭头位于工作区名称栏：收起时显示下方 icon 列表，展开时隐藏 icon 并显示 threads 列表。
                        if session_count > 0 {
                            let expand_rect =
                                Rect::new(after_title_x + 2.0, card.y + 4.0, 18.0, 18.0);
                            if expand_rect.contains(state.hover.0, state.hover.1) {
                                frame.rect_clipped(expand_rect, 4.0, p.hover, list);
                            }
                            icons::chevron(
                                frame,
                                (
                                    expand_rect.x + expand_rect.w * 0.5,
                                    expand_rect.y + expand_rect.h * 0.5,
                                ),
                                6.5,
                                if expanded {
                                    icons::Direction::Down
                                } else {
                                    icons::Direction::Right
                                },
                                p.text_muted,
                                list,
                            );
                            push_hit(
                                out,
                                expand_rect,
                                list,
                                HitTarget::ToggleWorktreeSessions(wt_path.clone()),
                            );
                        }

                        if show_actions {
                            let btn_y = if expanded {
                                card.y + 5.0
                            } else {
                                card.bottom() - 21.0
                            };
                            let new_s = Rect::new(
                                card.right() - if !is_main { 44.0 } else { 24.0 },
                                btn_y,
                                18.0,
                                18.0,
                            );
                            let plus_hovered = new_s.contains(state.hover.0, state.hover.1);
                            draw_winc_button(frame, p, new_s, list, plus_hovered, picker_for_this);
                            icons::plus(
                                frame,
                                (new_s.x + new_s.w * 0.5, new_s.y + new_s.h * 0.5),
                                8.0,
                                if picker_for_this || plus_hovered {
                                    p.text
                                } else {
                                    p.text_muted
                                },
                                list,
                            );
                            push_hit(
                                out,
                                new_s,
                                list,
                                HitTarget::ToggleWorktreeClientPicker(
                                    proj.root.clone(),
                                    wt_path.clone(),
                                ),
                            );
                            if picker_for_this
                                && new_s.bottom() >= list.y
                                && new_s.y <= list.bottom()
                            {
                                wt_picker_anchor = Some(new_s);
                            }

                            if !is_main {
                                let rm = Rect::new(card.right() - 24.0, btn_y, 18.0, 18.0);
                                draw_tiny_icon(frame, p, rm, state.hover, list, |f, c, col, cl| {
                                    icons::close(f, c, 7.5, col, cl);
                                });
                                push_hit(
                                    out,
                                    rm,
                                    list,
                                    HitTarget::RequestRemoveWorktree(
                                        proj.root.clone(),
                                        wt_path.clone(),
                                    ),
                                );
                            }
                        }

                        // 二选一展示：收起时显示客户端图标行，展开时隐藏图标行并展示 threads 列表。
                        if !expanded {
                            let mut ix = title_x + 2.0;
                            let iy = card.bottom() - 12.0;
                            let max_icons_right = card.right() - if !is_main { 52.0 } else { 32.0 };
                            if !real_sessions.is_empty() {
                                let total = real_sessions.len();
                                for (shown, s) in real_sessions.iter().enumerate() {
                                    let icon_rect = Rect::new(ix - 2.0, iy - 9.0, 18.0, 18.0);
                                    if shown > 0 && icon_rect.right() > max_icons_right {
                                        let rest = format!("+{}", total - shown);
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (ix, fonts.ui_baseline(icon_rect, fonts.ui_small)),
                                            &rest,
                                            p.text_dim,
                                            list,
                                        );
                                        break;
                                    }
                                    let is_active_s = active_wt && s.active;
                                    let ihovered = icon_rect.contains(state.hover.0, state.hover.1);
                                    if is_active_s {
                                        frame.rect_clipped(
                                            icon_rect,
                                            4.0,
                                            p.selected_inactive,
                                            list,
                                        );
                                        draw_surface(
                                            frame,
                                            icon_rect,
                                            p.selected_inactive,
                                            p.accent.alpha(0.65),
                                            4.0,
                                            list,
                                        );
                                    } else if ihovered {
                                        frame.rect_clipped(icon_rect, 4.0, p.hover, list);
                                    }
                                    let col = if is_active_s || ihovered || s.waiting || s.running {
                                        p.text
                                    } else {
                                        p.text_muted
                                    };
                                    draw_client_icon(
                                        frame,
                                        s.backend_key,
                                        (
                                            icon_rect.x + icon_rect.w * 0.5,
                                            icon_rect.y + icon_rect.h * 0.5,
                                        ),
                                        13.0,
                                        col,
                                        list,
                                    );
                                    if s.waiting || s.running || s.failed {
                                        let dot_col = if s.failed {
                                            p.error
                                        } else if s.waiting {
                                            p.warning
                                        } else {
                                            p.accent
                                        };
                                        frame.rect_clipped(
                                            Rect::new(
                                                icon_rect.right() - 4.0,
                                                icon_rect.y + 1.0,
                                                4.0,
                                                4.0,
                                            ),
                                            2.0,
                                            dot_col,
                                            list,
                                        );
                                    }
                                    push_hit(
                                        out,
                                        icon_rect,
                                        list,
                                        HitTarget::SelectAgentSession {
                                            worktree: s.worktree.clone(),
                                            backend_key: s.backend_key.to_owned(),
                                            session_id: s.id.clone(),
                                        },
                                    );
                                    ix += 20.0;
                                }
                            } else if wt_sessions.is_empty() {
                                let max_empty_w = (max_icons_right - ix).max(0.0);
                                if max_empty_w > 12.0 {
                                    let label =
                                        ellipsize(frame, "暂无会话", fonts.ui_small, max_empty_w);
                                    frame.text(
                                        Font::ui(fonts.ui_small),
                                        (ix, iy + fonts.ui_small * 0.35),
                                        &label,
                                        p.text_dim,
                                        list,
                                    );
                                }
                            } else {
                                let total = wt_sessions.len();
                                for (shown, s) in wt_sessions.iter().enumerate() {
                                    let icon_rect = Rect::new(ix - 2.0, iy - 9.0, 18.0, 18.0);
                                    if shown > 0 && icon_rect.right() > max_icons_right {
                                        let rest = format!("+{}", total - shown);
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (ix, fonts.ui_baseline(icon_rect, fonts.ui_small)),
                                            &rest,
                                            p.text_dim,
                                            list,
                                        );
                                        break;
                                    }
                                    let ihovered = icon_rect.contains(state.hover.0, state.hover.1);
                                    if ihovered {
                                        frame.rect_clipped(icon_rect, 4.0, p.hover, list);
                                    }
                                    let col = if s.status == SessionStatus::Running {
                                        p.warning
                                    } else if s.status == SessionStatus::Ready || ihovered {
                                        p.text
                                    } else {
                                        p.text_muted
                                    };
                                    draw_backend_glyph(
                                        frame,
                                        p,
                                        fonts,
                                        s.backend,
                                        (
                                            icon_rect.x + icon_rect.w * 0.5,
                                            icon_rect.y + icon_rect.h * 0.5,
                                        ),
                                        col,
                                        list,
                                    );
                                    push_hit(
                                        out,
                                        icon_rect,
                                        list,
                                        HitTarget::SelectSession(s.id.clone()),
                                    );
                                    ix += 20.0;
                                }
                            }
                        } else {
                            let mut sy = card.y + 30.0;
                            if !real_sessions.is_empty() {
                                for s in &real_sessions {
                                    let is_active_s = active_wt && s.active;
                                    let srow = Rect::new(
                                        card.x + 8.0,
                                        sy,
                                        (card.w - 16.0).max(20.0),
                                        24.0,
                                    );
                                    draw_thread_row(
                                        frame,
                                        p,
                                        fonts,
                                        state,
                                        out,
                                        list,
                                        srow,
                                        s,
                                        is_active_s,
                                    );
                                    sy += 26.0;
                                }
                            } else {
                                for s in &wt_sessions {
                                    let is_active_s = active_wt
                                        && state.snapshot.active_session.as_deref()
                                            == Some(s.id.as_str());
                                    let srow = Rect::new(
                                        card.x + 8.0,
                                        sy,
                                        (card.w - 16.0).max(20.0),
                                        24.0,
                                    );
                                    if srow.bottom() >= list.y && srow.y <= list.bottom() {
                                        let shover = srow.contains(state.hover.0, state.hover.1);
                                        if is_active_s || shover {
                                            frame.rect_clipped(srow, RADIUS_ROW, p.hover, list);
                                        }
                                        if s.status == SessionStatus::Running {
                                            frame.rect_clipped(
                                                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                                                3.0,
                                                p.warning,
                                                list,
                                            );
                                        } else {
                                            icons::check(
                                                frame,
                                                (srow.x + 9.0, srow.y + 12.0),
                                                8.5,
                                                p.text_dim,
                                                list,
                                            );
                                        }
                                        draw_backend_glyph(
                                            frame,
                                            p,
                                            fonts,
                                            s.backend,
                                            (srow.x + 28.0, srow.y + 12.0),
                                            if is_active_s { p.text } else { p.text_muted },
                                            list,
                                        );
                                        let show_close = shover || is_active_s;
                                        let stxt =
                                            format_relative_time(s.updated_at, state.now_secs);
                                        let stw = frame.measure(Font::ui(fonts.ui_small), &stxt);
                                        let right_pad = if show_close { 24.0 } else { 6.0 };
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (
                                                srow.right() - stw - right_pad,
                                                fonts.ui_baseline(srow, fonts.ui_small),
                                            ),
                                            &stxt,
                                            p.text_dim,
                                            list,
                                        );
                                        let stitle = ellipsize(
                                            frame,
                                            &s.title,
                                            fonts.ui_small,
                                            (srow.w - stw - right_pad - 44.0).max(16.0),
                                        );
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (
                                                srow.x + 41.0,
                                                fonts.ui_baseline(srow, fonts.ui_small),
                                            ),
                                            &stitle,
                                            if is_active_s { p.text } else { p.text_muted },
                                            list,
                                        );
                                        push_hit(
                                            out,
                                            srow,
                                            list,
                                            HitTarget::SelectSession(s.id.clone()),
                                        );
                                        if show_close {
                                            let close_rect = Rect::new(
                                                srow.right() - 20.0,
                                                srow.y + 3.0,
                                                18.0,
                                                18.0,
                                            );
                                            draw_tiny_icon(
                                                frame,
                                                p,
                                                close_rect,
                                                state.hover,
                                                list,
                                                |f, c, col, cl| {
                                                    icons::close(f, c, 7.5, col, cl);
                                                },
                                            );
                                            push_hit(
                                                out,
                                                close_rect,
                                                list,
                                                HitTarget::CloseSession(s.id.clone()),
                                            );
                                        }
                                    }
                                    sy += 26.0;
                                }
                            }
                        }
                    }
                    y += card_h + 2.0;
                }

                if let Some(pending) = state.pending_remove
                    && pending.repo == proj.root
                {
                    let card = Rect::new(list.x + pad, y + 2.0, inner_w, 52.0);
                    if card.bottom() >= list.y && card.y <= list.bottom() {
                        draw_surface(
                            frame,
                            card,
                            p.group_bg,
                            p.border.alpha(0.45),
                            RADIUS_ROW,
                            list,
                        );
                        let msg = match pending.check {
                            Some(c) => format!(
                                "Δ{} ?{} · {}",
                                c.changed,
                                c.untracked,
                                if c.merged { "已合并" } else { "未合并" }
                            ),
                            None => "正在检查改动…".to_owned(),
                        };
                        frame.text(
                            Font::ui(fonts.ui_small),
                            (card.x + 8.0, card.y + 17.0),
                            &msg,
                            p.text_muted,
                            list,
                        );
                        let force = pending
                            .check
                            .is_some_and(|c| c.changed > 0 || c.untracked > 0 || !c.merged);
                        let ok = Rect::new(card.x + 8.0, card.y + 26.0, 68.0, 20.0);
                        let cancel = Rect::new(ok.right() + 6.0, card.y + 26.0, 52.0, 20.0);
                        draw_pill_button(
                            frame,
                            p,
                            fonts,
                            ok,
                            if force { "强制移除" } else { "移除" },
                            true,
                            state.hover,
                            list,
                        );
                        draw_pill_button(frame, p, fonts, cancel, "取消", false, state.hover, list);
                        push_hit(
                            out,
                            ok,
                            list,
                            HitTarget::ConfirmRemoveWorktree {
                                repo: pending.repo.clone(),
                                path: pending.path.clone(),
                                force,
                            },
                        );
                        push_hit(out, cancel, list, HitTarget::CancelRemoveWorktree);
                    }
                    y += 58.0;
                }

                y += 6.0;
            }
        }
    }

    let content_h = (y + state.nav_scroll) - list.y + 14.0;
    out.nav_max_scroll = (content_h - list.h).max(0.0);
    wt_picker_anchor
}

const REPO_FOLDER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/></svg>"#;

fn repository_badge_geometry(avatar: Rect, compact: bool) -> (Rect, f32) {
    if compact {
        let badge = Rect::new(avatar.x - 1.0, avatar.bottom() - 10.0, 11.0, 11.0);
        (badge, 6.5)
    } else {
        let badge = Rect::new(avatar.x - 1.5, avatar.bottom() - 12.5, 14.0, 14.0);
        (badge, 8.5)
    }
}

fn draw_repository_badge(
    frame: &mut Frame<'_>,
    p: &Palette,
    avatar: Rect,
    compact: bool,
    clip: Rect,
) {
    let (badge, icon_size) = repository_badge_geometry(avatar, compact);
    let radius = badge.h * 0.5;
    let fill = p.sidebar_bg.alpha(if p.dark { 0.62 } else { 0.78 });
    let edge = if p.dark {
        Color::hex(0xFFFFFF).alpha(0.22)
    } else {
        Color::hex(0x000000).alpha(0.14)
    };
    frame.rect_clipped(badge, radius, fill, clip);
    frame.stroke_rounded(badge, radius, StrokeStyle::new(1.0), edge, clip);
    draw_mono_svg_icon(
        frame,
        "ade-bot-repo-folder",
        REPO_FOLDER_SVG,
        (badge.x + badge.w * 0.5, badge.y + badge.h * 0.5),
        icon_size,
        p.text,
        clip,
    );
}

fn draw_home_icon(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let segs = [
        Stroke::Line(cx - 5.0, cy - 0.5, cx, cy - 5.0),
        Stroke::Line(cx, cy - 5.0, cx + 5.0, cy - 0.5),
        Stroke::Line(cx - 3.6, cy - 1.5, cx - 3.6, cy + 4.5),
        Stroke::Line(cx + 3.6, cy - 1.5, cx + 3.6, cy + 4.5),
        Stroke::Line(cx - 3.6, cy + 4.5, cx + 3.6, cy + 4.5),
    ];
    frame.stroke(&segs, 1.2, color, clip);
}

fn draw_backend_glyph(
    frame: &mut Frame<'_>,
    _p: &Palette,
    _fonts: ShellFonts,
    backend: Backend,
    (cx, cy): (f32, f32),
    color: Color,
    clip: Rect,
) {
    draw_client_icon(frame, backend.key(), (cx, cy), 13.0, color, clip);
}

/// 与 `winc_theme::Palette::badges` 对应的徽章色槽数量（绘制时始终以 `p.badges.len()` 为准）。
pub(crate) const BADGE_COLOR_COUNT: usize = 10;

pub(crate) fn badge_slot_hash(key: &str, len: usize) -> usize {
    let mut hash: usize = 0;
    for b in key.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as usize);
    }
    hash % len.max(1)
}

/// 为项目列表分配互不撞色的徽章槽位（保留显式指定的槽位，未指定时跳过 `Home` 从路径哈希起取首个空闲色槽）。
fn resolve_project_badge_colors(projects: &[ProjectRecord], len: usize) -> Vec<usize> {
    if len == 0 {
        return vec![0; projects.len()];
    }
    let mut taken = vec![false; len];
    let mut slots: Vec<Option<usize>> = projects
        .iter()
        .map(|proj| {
            if proj.name.eq_ignore_ascii_case("home") {
                return Some(0);
            }
            let slot = proj.color.map(usize::from).filter(|&c| c < len)?;
            taken[slot] = true;
            Some(slot)
        })
        .collect();
    for (proj, slot) in projects.iter().zip(&mut slots) {
        if slot.is_none() {
            let key = proj.root.to_string_lossy();
            let start = badge_slot_hash(&key, len);
            let chosen = (0..len)
                .map(|offset| (start + offset) % len)
                .find(|&candidate| !taken[candidate])
                .unwrap_or(start);
            taken[chosen] = true;
            *slot = Some(chosen);
        }
    }
    slots.into_iter().map(|s| s.unwrap_or(0)).collect()
}

#[allow(clippy::too_many_arguments)]
fn draw_bot_avatar(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    name: &str,
    avatar: Option<&str>,
    color_slot: Option<u8>,
    rect: Rect,
    radius: f32,
    font_size: f32,
    clip: Rect,
) {
    let slot = color_slot
        .map(usize::from)
        .unwrap_or_else(|| badge_slot_hash(name, p.badges.len()));
    let (abg, afg) = p.badges[slot % p.badges.len()];
    frame.rect_clipped(rect, radius, abg, clip);
    if let Some(preset) = avatar.and_then(crate::avatars::find_bot_avatar) {
        let icon_size = (rect.w.min(rect.h) * 0.62).round().max(10.0);
        draw_mono_svg_icon(
            frame,
            preset.key,
            preset.svg,
            (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
            icon_size,
            afg,
            clip,
        );
    } else {
        let glyph = monogram(name);
        let gw = frame.measure(Font::ui(font_size).bold(), &glyph);
        frame.text(
            Font::ui(font_size).bold(),
            (
                rect.x + (rect.w - gw) * 0.5,
                fonts.ui_baseline(rect, font_size),
            ),
            &glyph,
            afg,
            clip,
        );
    }
}

fn project_monogram(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
            if out.chars().count() == 2 {
                break;
            }
        }
    }
    if out.is_empty() { "P".to_owned() } else { out }
}

fn monogram(name: &str) -> String {
    name.chars()
        .next()
        .map_or_else(|| "B".to_owned(), |c| c.to_string())
}

fn format_relative_time(ts: u64, now: u64) -> String {
    if ts == 0 || now == 0 {
        return "刚刚".to_owned();
    }
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "刚刚".to_owned()
    } else if diff < 3600 {
        format!("{}分钟", diff / 60)
    } else if diff < 86_400 {
        format!("{}小时", diff / 3600)
    } else {
        format!("{}天", diff / 86_400)
    }
}

fn draw_session_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) {
    let main = state.layout.main.inset(1.0, 1.0);
    let hdr = Rect::new(main.x, main.y, main.w, PANE_HEADER_HEIGHT.min(main.h));
    // 右侧 Diff 闭合时，中间卡片右上角需要避让原生窗口控制按钮。
    let right_inset = if state.layout.diff.is_none() {
        (state.controls_right_inset - ISLAND_MARGIN).max(8.0)
    } else {
        10.0
    };

    // 极淡底线分隔顶部 Tab 栏
    frame.rect(
        Rect::new(
            hdr.x + 12.0,
            hdr.bottom() - 1.0,
            (hdr.w - 24.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.28),
    );

    // Diff 折叠时在主区右上角提供快捷展开按钮
    if state.layout.diff.is_none() {
        let toggle = Rect::new(
            hdr.right() - right_inset - BUTTON_SMALL,
            hdr.y + 6.0,
            BUTTON_SMALL,
            BUTTON_SMALL,
        );
        draw_icon_btn(frame, p, toggle, state.hover, hdr, |f, c, col, cl| {
            icons::code(f, c, col, cl);
        });
        push_top_hit(out, toggle, HitTarget::ToggleDiff);
    }

    // 顶部 Tab 条：仅展示当前工作树下的会话（不再重复标注当前工作区名称）。
    let wt_sessions: Vec<&SessionRecord> = match state.selected_worktree {
        Some(wt) => state
            .snapshot
            .sessions
            .iter()
            .filter(|s| &s.worktree_path == wt)
            .collect(),
        None => Vec::new(),
    };
    let active: Option<&SessionRecord> = state
        .snapshot
        .active_session
        .as_deref()
        .and_then(|id| wt_sessions.iter().copied().find(|s| s.id == id))
        .or_else(|| wt_sessions.first().copied());

    let tab_limit_x = hdr.right()
        - right_inset
        - if state.layout.diff.is_none() {
            BUTTON_SMALL + 8.0
        } else {
            4.0
        };
    let mut tx = hdr.x + 8.0;
    let tab_y = hdr.y + (hdr.h - TAB_HEIGHT) * 0.5;
    for s in &wt_sessions {
        let is_active = active.is_some_and(|a| a.id == s.id);
        let label = ellipsize(frame, &s.title, fonts.ui_small, 132.0);
        let tw = (frame.measure(Font::ui(fonts.ui_small), &label) + 50.0).clamp(86.0, 176.0);
        if tx + tw > tab_limit_x - BUTTON_SMALL - 6.0 {
            break;
        }
        let tab_rect = Rect::new(tx, tab_y, tw, TAB_HEIGHT);
        let hovered = tab_rect.contains(state.hover.0, state.hover.1);
        if is_active {
            draw_winc_surface(frame, tab_rect, p.tab_fill, p.tab_edge, RADIUS_TAB, hdr);
        } else if hovered {
            frame.rect_clipped(tab_rect, RADIUS_TAB, p.hover, hdr);
        }
        draw_backend_glyph(
            frame,
            p,
            fonts,
            s.backend,
            (tab_rect.x + 13.0, tab_rect.y + tab_rect.h * 0.5),
            if is_active { p.text } else { p.text_muted },
            tab_rect,
        );
        frame.text(
            Font::ui(fonts.ui_small),
            (
                tab_rect.x + 25.0,
                fonts.ui_baseline(tab_rect, fonts.ui_small),
            ),
            &label,
            if is_active { p.text } else { p.text_muted },
            tab_rect,
        );
        push_top_hit(out, tab_rect, HitTarget::SelectSession(s.id.clone()));

        if is_active || hovered {
            let close_rect = Rect::new(tab_rect.right() - 20.0, tab_rect.y + 4.0, 18.0, 18.0);
            draw_tiny_icon(frame, p, close_rect, state.hover, hdr, |f, c, col, cl| {
                icons::close(f, c, 7.5, col, cl);
            });
            push_top_hit(out, close_rect, HitTarget::CloseSession(s.id.clone()));
        }
        tx += tw + TAB_GAP;
    }

    // 顶部 `+` 新建会话按钮（点击弹出客户端选择菜单：Codex / Claude / Antigravity / OpenCode）
    let plus_rect = Rect::new(
        tx.min(tab_limit_x - BUTTON_SMALL),
        hdr.y + 6.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    if plus_rect.right() <= tab_limit_x + 1.0 && state.selected_worktree.is_some() {
        draw_winc_button(
            frame,
            p,
            plus_rect,
            hdr,
            plus_rect.contains(state.hover.0, state.hover.1),
            state.client_picker_open,
        );
        icons::plus(
            frame,
            (
                plus_rect.x + plus_rect.w * 0.5,
                plus_rect.y + plus_rect.h * 0.5,
            ),
            9.5,
            if state.client_picker_open || plus_rect.contains(state.hover.0, state.hover.1) {
                p.text
            } else {
                p.text_muted
            },
            hdr,
        );
        push_top_hit(out, plus_rect, HitTarget::ToggleClientPicker);
    }

    let Some(session) = active else {
        let body = Rect::new(
            main.x,
            hdr.bottom(),
            main.w,
            (main.bottom() - hdr.bottom()).max(0.0),
        );
        draw_welcome_state(frame, p, fonts, body, state.hover, out);
        if state.client_picker_open {
            draw_client_picker_popover(
                frame,
                p,
                fonts,
                state.client_order,
                plus_rect,
                main,
                state.hover,
                out,
                false,
                None,
                HitTarget::NewSessionWithBackend,
            );
        }
        return;
    };

    // 阅读与输入居中约束（宽屏更优雅）
    let pad_x = 18.0;
    let max_col = 820.0;
    let col_w = (main.w - pad_x * 2.0).max(100.0).min(max_col);
    let col_x = main.x + (main.w - col_w) * 0.5;

    // 底部复用经典 Winc 对话框样式（`composer.rs`：group_bg + accent/border 1px 描边 + RADIUS_ROW + 3.0 + 底部工具栏）
    let composer_pad = 10.0;
    let composer_pad_y = 8.0;
    let comp_h = COMPOSER_HEIGHT.min((main.h - hdr.h - 24.0).max(68.0));
    let comp_box = Rect::new(col_x, main.bottom() - comp_h - 12.0, col_w, comp_h);
    let focused = state.focus == FocusTarget::Composer;
    let edge = if focused {
        p.accent.alpha(0.5)
    } else {
        p.border
    };
    draw_winc_surface(frame, comp_box, p.group_bg, edge, RADIUS_ROW + 3.0, main);

    let footer = Rect::new(
        comp_box.x + composer_pad,
        comp_box.bottom() - BUTTON_SMALL - composer_pad_y,
        (comp_box.w - 2.0 * composer_pad).max(0.0),
        BUTTON_SMALL,
    );
    let input_rect = Rect::new(
        comp_box.x + composer_pad,
        comp_box.y + composer_pad_y,
        (comp_box.w - 2.0 * composer_pad).max(40.0),
        (footer.y - (comp_box.y + composer_pad_y) - 4.0).max(24.0),
    );
    let placeholder = format!(
        "向 {} 发送消息…（Enter 发送，Shift+Enter 换行）",
        session.backend.name()
    );
    let caret_rect = draw_text_field_multiline(
        frame,
        p,
        fonts,
        input_rect,
        state.composer,
        &placeholder,
        focused,
        if focused { state.ime_preedit } else { None },
        comp_box,
    );
    if focused {
        out.ime_cursor = caret_rect;
    }
    out.hits.push(HitRegion {
        rect: input_rect,
        target: HitTarget::Composer,
    });

    // 底部左：权限与客户端信息（沿用 Winc `draw_winc_button`）
    let client_lbl = session.backend.name();
    let client_w = frame.measure(Font::ui(fonts.ui_small), client_lbl) + 22.0;
    let client_rect = Rect::new(footer.x, footer.y, client_w, footer.h);
    draw_winc_button(
        frame,
        p,
        client_rect,
        footer,
        client_rect.contains(state.hover.0, state.hover.1),
        false,
    );
    frame.text(
        Font::ui(fonts.ui_small),
        (
            client_rect.x + 6.0,
            fonts.ui_baseline(client_rect, fonts.ui_small),
        ),
        client_lbl,
        p.text_muted,
        footer,
    );
    icons::chevron(
        frame,
        (
            client_rect.right() - 8.0,
            client_rect.y + client_rect.h * 0.5,
        ),
        6.0,
        icons::Direction::Down,
        p.text_muted,
        footer,
    );
    out.hits.push(HitRegion {
        rect: client_rect,
        target: HitTarget::ToggleClientPicker,
    });

    // 底部右：`变更` + `发送` / `停止`（与 Winc composer.rs 完全一致的底栏布局）
    let is_running = session.status == SessionStatus::Running;
    let send_label = if is_running { "停止" } else { "发送" };
    let send_w = (frame.measure(Font::ui(fonts.ui_small), send_label) + 18.0).max(52.0);
    let send_rect = Rect::new(footer.right() - send_w, footer.y, send_w, footer.h);
    draw_winc_button(
        frame,
        p,
        send_rect,
        footer,
        send_rect.contains(state.hover.0, state.hover.1),
        !is_running,
    );
    let stw = frame.measure(Font::ui(fonts.ui_small), send_label);
    frame.text(
        Font::ui(fonts.ui_small),
        (
            send_rect.x + (send_rect.w - stw) * 0.5,
            fonts.ui_baseline(send_rect, fonts.ui_small),
        ),
        send_label,
        if is_running { p.error } else { p.text },
        footer,
    );
    out.hits.push(HitRegion {
        rect: send_rect,
        target: if is_running {
            HitTarget::StopTurn
        } else {
            HitTarget::SendPrompt
        },
    });

    let changes_label = "变更";
    let changes_w = frame.measure(Font::ui(fonts.ui_small), changes_label) + 16.0;
    let changes_rect = Rect::new(send_rect.x - 4.0 - changes_w, footer.y, changes_w, footer.h);
    draw_winc_button(
        frame,
        p,
        changes_rect,
        footer,
        changes_rect.contains(state.hover.0, state.hover.1),
        state.diff_open,
    );
    let ctw = frame.measure(Font::ui(fonts.ui_small), changes_label);
    frame.text(
        Font::ui(fonts.ui_small),
        (
            changes_rect.x + (changes_rect.w - ctw) * 0.5,
            fonts.ui_baseline(changes_rect, fonts.ui_small),
        ),
        changes_label,
        if state.diff_open {
            p.text
        } else {
            p.text_muted
        },
        footer,
    );
    out.hits.push(HitRegion {
        rect: changes_rect,
        target: HitTarget::ToggleDiff,
    });

    // 转录滚动区
    let scroll_area = Rect::new(
        main.x,
        hdr.bottom(),
        main.w,
        (comp_box.y - 10.0 - hdr.bottom()).max(0.0),
    );
    let mut y = scroll_area.y + 14.0 - state.main_scroll;
    let entries = state
        .snapshot
        .transcripts
        .get(&session.id)
        .map_or(&[][..], Vec::as_slice);

    if entries.is_empty()
        && session.pending_approvals.is_empty()
        && session.pending_elicitations.is_empty()
    {
        let hint = "已就绪，输入内容开始对话。";
        let hw = frame.measure(Font::ui(fonts.ui), hint);
        frame.text(
            Font::ui(fonts.ui),
            (
                col_x + (col_w - hw) * 0.5,
                scroll_area.y + scroll_area.h * 0.46,
            ),
            hint,
            p.text_dim,
            scroll_area,
        );
    } else {
        for entry in entries {
            y += draw_transcript_card(frame, p, fonts, col_x, y, col_w, entry, scroll_area);
            y += 10.0;
        }
    }

    for &approval_id in &session.pending_approvals {
        let summary = state
            .snapshot
            .inbox
            .iter()
            .find(|i| i.kind == InboxKind::ApprovalPending && i.request_id == Some(approval_id))
            .map_or("Command / file approval required", |i| i.summary.as_str());
        y += draw_inline_prompt_card(
            frame,
            p,
            fonts,
            Rect::new(col_x, y, col_w, 66.0),
            "需要审批",
            p.warning,
            summary,
            state.hover,
            scroll_area,
            out,
            HitTarget::RespondApproval {
                approval_id,
                decision: ApprovalDecision::Accept,
            },
            HitTarget::RespondApproval {
                approval_id,
                decision: ApprovalDecision::Decline,
            },
        ) + 10.0;
    }

    for &elicitation_id in &session.pending_elicitations {
        let summary = state
            .snapshot
            .inbox
            .iter()
            .find(|i| {
                i.kind == InboxKind::ElicitationPending && i.request_id == Some(elicitation_id)
            })
            .map_or("Agent requested input", |i| i.summary.as_str());
        y += draw_inline_prompt_card(
            frame,
            p,
            fonts,
            Rect::new(col_x, y, col_w, 66.0),
            "等待补充信息",
            p.accent,
            summary,
            state.hover,
            scroll_area,
            out,
            HitTarget::AcceptElicitation(elicitation_id),
            HitTarget::DeclineElicitation(elicitation_id),
        ) + 10.0;
    }

    let content_h = (y + state.main_scroll) - scroll_area.y + 12.0;
    out.main_max_scroll = (content_h - scroll_area.h).max(0.0);

    // 浮层最后绘制，保证命中优先级最高
    if state.client_picker_open {
        draw_client_picker_popover(
            frame,
            p,
            fonts,
            state.client_order,
            plus_rect,
            main,
            state.hover,
            out,
            false,
            None,
            HitTarget::NewSessionWithBackend,
        );
    }
}

fn client_picker_popover_rect(
    anchor: Rect,
    bounds: Rect,
    align_right: bool,
    client_count: usize,
) -> Rect {
    let pop_w = 168.0_f32.min((bounds.w - 12.0).max(120.0));
    let pop_h = 26.0 + client_count as f32 * 28.0 + 6.0;
    let min_x = bounds.x + 4.0;
    let max_x = (bounds.right() - pop_w - if align_right { 6.0 } else { 8.0 }).max(min_x);
    let px = if align_right {
        (anchor.right() - pop_w).clamp(min_x, max_x)
    } else {
        anchor.x.clamp(bounds.x, max_x)
    };
    let min_y = bounds.y + 4.0;
    let max_y = (bounds.bottom() - pop_h - 4.0).max(min_y);
    let below_y = anchor.bottom() + 6.0;
    let above_y = anchor.y - 6.0 - pop_h;
    let py = if below_y + pop_h <= bounds.bottom() - 4.0 {
        below_y.max(min_y)
    } else if above_y >= min_y {
        above_y
    } else {
        below_y.clamp(min_y, max_y)
    };
    Rect::new(px, py, pop_w, pop_h)
}

const WELCOME_BRAND_TITLE: &str = crate::APP_TITLE;
const WELCOME_BRAND_TAGLINE: &str = "一个人，一支 AI 研发团队";
const WELCOME_HINT: &str = "点击左侧工作区自动打开默认会话，或点击顶部 + 选择客户端新建";

// 与 `xtask/assets/krabo/icon.svg` 完全一致的 01 圆角代码双钳胶囊眼矢量参数。
const KRABO_ICON_VIEWBOX: f32 = 1024.0;
const KRABO_ICON_TILE_COLOR: Color = Color::hex(0xFD5541);
const KRABO_ICON_INK_COLOR: Color = Color::hex(0x060D30);

/// 在 `rect` 内按 `xtask/assets/krabo/icon.svg` 1:1 比例绘制 Krabo 01 圆角代码双钳胶囊眼图标。
fn draw_krabo_logo(frame: &mut Frame<'_>, rect: Rect, clip: Rect) {
    let size = rect.w.min(rect.h);
    if size <= 0.0 {
        return;
    }
    let s = size / KRABO_ICON_VIEWBOX;
    let ox = rect.x + (rect.w - size) * 0.5;
    let oy = rect.y + (rect.h - size) * 0.5;

    let tile = Rect::new(ox + 52.0 * s, oy + 52.0 * s, 920.0 * s, 920.0 * s);
    frame.rect_clipped(tile, 221.0 * s, KRABO_ICON_TILE_COLOR, clip);

    let mut brackets = cpui_render::Path::new();
    brackets
        .move_to(ox + 328.0 * s, oy + 388.0 * s)
        .line_to(ox + 181.0 * s, oy + 512.0 * s)
        .line_to(ox + 328.0 * s, oy + 636.0 * s)
        .move_to(ox + 696.0 * s, oy + 388.0 * s)
        .line_to(ox + 843.0 * s, oy + 512.0 * s)
        .line_to(ox + 696.0 * s, oy + 636.0 * s);
    let style = StrokeStyle::new(101.0 * s)
        .cap(LineCap::Round)
        .join(LineJoin::Round);
    frame.stroke_path(&brackets, style, KRABO_ICON_INK_COLOR, clip);

    let left_eye = Rect::new(ox + 400.5 * s, oy + 437.5 * s, 80.0 * s, 149.0 * s);
    let right_eye = Rect::new(ox + 543.5 * s, oy + 437.5 * s, 80.0 * s, 149.0 * s);
    frame.rect_clipped(left_eye, 40.0 * s, KRABO_ICON_INK_COLOR, clip);
    frame.rect_clipped(right_eye, 40.0 * s, KRABO_ICON_INK_COLOR, clip);
}

struct WelcomeLayout {
    logo: Rect,
    title_size: f32,
    title_row: Rect,
    tagline_size: f32,
    tagline_y: f32,
    tagline_line_h: f32,
    hint_y: f32,
    hint_line_h: f32,
    add_project: Rect,
    new_session: Rect,
    #[cfg(test)]
    stacked_buttons: bool,
}

#[allow(clippy::too_many_arguments)]
fn compute_welcome_layout(
    body: Rect,
    fonts: ShellFonts,
    tagline_line_count: usize,
    hint_line_count: usize,
) -> WelcomeLayout {
    let pad_x = 16.0_f32.min(body.w * 0.08);
    let avail_w = (body.w - pad_x * 2.0).max(24.0);
    let compact_h = body.h < 300.0;

    let logo_size = if body.w >= 460.0 && body.h >= 360.0 {
        64.0_f32
    } else if body.w >= 300.0 && body.h >= 260.0 {
        52.0
    } else {
        40.0
    }
    .min(avail_w)
    .min((body.h * 0.24).max(24.0));

    let title_size = fonts.ui + if body.w >= 460.0 { 9.0 } else { 6.0 };
    let tagline_size = fonts.ui + if body.w >= 460.0 { 1.0 } else { 0.0 };
    let title_h = (title_size * 1.25).ceil();
    let tagline_line_h = (tagline_size * 1.45).ceil();
    let hint_line_h = (fonts.ui_small * 1.5).ceil();

    let gap_logo_title = if compact_h { 10.0 } else { 14.0 };
    let gap_title_tagline = 6.0;
    let gap_tagline_hint = 10.0;
    let gap_hint_buttons = if compact_h { 12.0 } else { 18.0 };

    let btn_h = 28.0;
    let btn_gap = 12.0;
    let stacked_buttons = avail_w < 204.0;
    let (btn_w, buttons_h) = if stacked_buttons {
        (avail_w.min(140.0), btn_h * 2.0 + 8.0)
    } else if avail_w >= 212.0 {
        (100.0, btn_h)
    } else {
        (((avail_w - btn_gap) * 0.5).floor(), btn_h)
    };

    let tagline_h = tagline_line_count.max(1) as f32 * tagline_line_h;
    let hint_h = hint_line_count.max(1) as f32 * hint_line_h;
    let total_h = logo_size
        + gap_logo_title
        + title_h
        + gap_title_tagline
        + tagline_h
        + gap_tagline_hint
        + hint_h
        + gap_hint_buttons
        + buttons_h;

    let top_pad = 16.0_f32.min(body.h * 0.06);
    let max_start_y = (body.bottom() - top_pad - total_h).max(body.y + top_pad);
    let start_y = (body.y + (body.h - total_h) * 0.46).clamp(body.y + top_pad, max_start_y);

    let cx = body.x + body.w * 0.5;
    let logo = Rect::new(cx - logo_size * 0.5, start_y, logo_size, logo_size);
    let title_row = Rect::new(body.x + pad_x, logo.bottom() + gap_logo_title, avail_w, title_h);
    let tagline_y = title_row.bottom() + gap_title_tagline;
    let hint_y = tagline_y + tagline_h + gap_tagline_hint;
    let btn_y = hint_y + hint_h + gap_hint_buttons;

    let (add_project, new_session) = if stacked_buttons {
        let bx = cx - btn_w * 0.5;
        (
            Rect::new(bx, btn_y, btn_w, btn_h),
            Rect::new(bx, btn_y + btn_h + 8.0, btn_w, btn_h),
        )
    } else {
        let row_w = btn_w * 2.0 + btn_gap;
        let bx = cx - row_w * 0.5;
        (
            Rect::new(bx, btn_y, btn_w, btn_h),
            Rect::new(bx + btn_w + btn_gap, btn_y, btn_w, btn_h),
        )
    };

    WelcomeLayout {
        logo,
        title_size,
        title_row,
        tagline_size,
        tagline_y,
        tagline_line_h,
        hint_y,
        hint_line_h,
        add_project,
        new_session,
        #[cfg(test)]
        stacked_buttons,
    }
}

fn draw_welcome_state(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    body: Rect,
    hover: (f32, f32),
    out: &mut DrawOutput,
) {
    if body.w <= 0.0 || body.h <= 0.0 {
        return;
    }
    let pad_x = 16.0_f32.min(body.w * 0.08);
    let max_text_w = (body.w - pad_x * 2.0).clamp(24.0, 460.0);
    let tagline_size = fonts.ui + if body.w >= 460.0 { 1.0 } else { 0.0 };
    let tagline_lines = wrap_lines(frame, WELCOME_BRAND_TAGLINE, tagline_size, max_text_w);
    let hint_lines = wrap_lines(frame, WELCOME_HINT, fonts.ui_small, max_text_w);

    let wl = compute_welcome_layout(body, fonts, tagline_lines.len(), hint_lines.len());
    draw_krabo_logo(frame, wl.logo, body);

    let title_text = ellipsize(frame, WELCOME_BRAND_TITLE, wl.title_size, max_text_w);
    let title_font = Font::ui(wl.title_size).bold();
    let tw = frame.measure(title_font, &title_text);
    frame.text(
        title_font,
        (
            body.x + (body.w - tw) * 0.5,
            fonts.ui_baseline(wl.title_row, wl.title_size),
        ),
        &title_text,
        p.text,
        body,
    );

    let tagline_font = Font::ui(wl.tagline_size);
    for (idx, line) in tagline_lines.iter().enumerate() {
        let row = Rect::new(
            body.x + pad_x,
            wl.tagline_y + idx as f32 * wl.tagline_line_h,
            (body.w - pad_x * 2.0).max(24.0),
            wl.tagline_line_h,
        );
        let lw = frame.measure(tagline_font, line);
        frame.text(
            tagline_font,
            (
                body.x + (body.w - lw) * 0.5,
                fonts.ui_baseline(row, wl.tagline_size),
            ),
            line,
            p.text_muted,
            body,
        );
    }

    let hint_font = Font::ui(fonts.ui_small);
    for (idx, line) in hint_lines.iter().enumerate() {
        let row = Rect::new(
            body.x + pad_x,
            wl.hint_y + idx as f32 * wl.hint_line_h,
            (body.w - pad_x * 2.0).max(24.0),
            wl.hint_line_h,
        );
        let lw = frame.measure(hint_font, line);
        frame.text(
            hint_font,
            (
                body.x + (body.w - lw) * 0.5,
                fonts.ui_baseline(row, fonts.ui_small),
            ),
            line,
            p.text_dim,
            body,
        );
    }

    draw_pill_button(frame, p, fonts, wl.add_project, "+ 项目", false, hover, body);
    draw_pill_button(frame, p, fonts, wl.new_session, "+ 会话", true, hover, body);
    push_hit(out, wl.add_project, body, HitTarget::AddProject);
    push_hit(out, wl.new_session, body, HitTarget::ToggleClientPicker);
}

#[allow(clippy::too_many_arguments)]
fn draw_client_picker_popover(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    clients: [Backend; 4],
    anchor: Rect,
    clip: Rect,
    hover: (f32, f32),
    out: &mut DrawOutput,
    align_right: bool,
    dismiss_bounds: Option<Rect>,
    target_for: impl Fn(Backend) -> HitTarget,
) {
    let pop = client_picker_popover_rect(anchor, clip, align_right, clients.len());
    if let Some(full_bounds) = dismiss_bounds {
        out.hits.push(HitRegion {
            rect: full_bounds,
            target: HitTarget::ClosePopovers,
        });
    }
    draw_winc_surface(frame, pop, p.popup_bg, p.popup_border, RADIUS_POPUP, clip);
    frame.text(
        Font::ui(fonts.ui_small).bold(),
        (pop.x + 12.0, pop.y + 18.0),
        "选择客户端新建会话",
        p.text_muted,
        clip,
    );
    let mut ry = pop.y + 26.0;
    for backend in clients {
        let row = Rect::new(pop.x + 6.0, ry, pop.w - 12.0, 26.0);
        draw_winc_button(frame, p, row, clip, row.contains(hover.0, hover.1), false);
        draw_backend_glyph(
            frame,
            p,
            fonts,
            backend,
            (row.x + 14.0, row.y + row.h * 0.5),
            p.text,
            clip,
        );
        frame.text(
            Font::ui(fonts.ui),
            (row.x + 28.0, fonts.ui_baseline(row, fonts.ui)),
            backend.name(),
            p.text,
            clip,
        );
        out.hits.push(HitRegion {
            rect: row,
            target: target_for(backend),
        });
        ry += 28.0;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_inline_prompt_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    card: Rect,
    title: &str,
    accent: Color,
    summary: &str,
    hover: (f32, f32),
    clip: Rect,
    out: &mut DrawOutput,
    accept_target: HitTarget,
    decline_target: HitTarget,
) -> f32 {
    if card.bottom() >= clip.y && card.y <= clip.bottom() {
        draw_surface(frame, card, p.group_bg, accent.alpha(0.5), RADIUS_TAB, clip);
        frame.text(
            Font::ui(fonts.ui).bold(),
            (card.x + 12.0, card.y + 21.0),
            title,
            accent,
            clip,
        );
        let txt = ellipsize(frame, summary, fonts.code, (card.w - 196.0).max(20.0));
        frame.text(
            Font::mono(fonts.code),
            (card.x + 12.0, card.y + 44.0),
            &txt,
            p.text_muted,
            clip,
        );
        let accept = Rect::new(card.right() - 160.0, card.y + 22.0, 70.0, 24.0);
        let decline = Rect::new(card.right() - 82.0, card.y + 22.0, 70.0, 24.0);
        draw_pill_button(frame, p, fonts, accept, "Accept", true, hover, clip);
        draw_pill_button(frame, p, fonts, decline, "Decline", false, hover, clip);
        push_hit(out, accept, clip, accept_target);
        push_hit(out, decline, clip, decline_target);
    }
    card.h
}

#[allow(clippy::too_many_arguments)]
fn draw_transcript_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    x: f32,
    y: f32,
    w: f32,
    entry: &TranscriptEntry,
    clip: Rect,
) -> f32 {
    let role_label = match entry.kind {
        TranscriptKind::User => "You",
        TranscriptKind::Message => "Agent",
        TranscriptKind::Commentary => "Note",
        TranscriptKind::Command => "Command",
        TranscriptKind::FileChange => "Files",
        TranscriptKind::Tool => "Tool",
        TranscriptKind::Error => "Error",
    };
    let role_color = match entry.kind {
        TranscriptKind::User => p.accent,
        TranscriptKind::Error => p.error,
        TranscriptKind::Command | TranscriptKind::Tool => p.text_dim,
        _ => p.text_muted,
    };
    let (card_bg, edge) = match entry.kind {
        TranscriptKind::User => (p.selected_inactive, p.accent.alpha(0.22)),
        TranscriptKind::Error => (p.group_bg, p.error.alpha(0.4)),
        TranscriptKind::Command | TranscriptKind::FileChange => (p.group_bg, p.border.alpha(0.30)),
        _ => (p.editor_bg, Color::hex(0x000000).alpha(0.0)),
    };

    let body = if entry.text.is_empty() {
        entry.output.as_str()
    } else {
        entry.text.as_str()
    };
    let lines = wrap_lines(frame, body, fonts.ui, (w - 28.0).max(40.0));
    let output_lines = if !entry.output.is_empty() && !entry.text.is_empty() {
        wrap_lines(frame, &entry.output, fonts.code, (w - 32.0).max(40.0))
    } else {
        Vec::new()
    };
    let line_h = fonts.ui_line_height.max(17.0);
    let mono_h = fonts.mono_line_height.max(16.0);
    let total_h = 24.0
        + lines.len().max(1) as f32 * line_h
        + if output_lines.is_empty() {
            0.0
        } else {
            12.0 + output_lines.len() as f32 * mono_h
        }
        + 10.0;

    let rect = Rect::new(x, y, w, total_h);
    if rect.bottom() >= clip.y && rect.y <= clip.bottom() {
        if entry.kind != TranscriptKind::Message {
            draw_surface(frame, rect, card_bg, edge, RADIUS_TAB, clip);
        }
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (x + 12.0, y + 17.0),
            role_label,
            role_color,
            clip,
        );
        let mut ly = y + 25.0;
        let mut in_code = false;
        for line in &lines {
            if line.trim_start().starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if in_code {
                frame.rect_clipped(
                    Rect::new(x + 10.0, ly - 1.0, w - 20.0, line_h),
                    3.0,
                    p.group_bg,
                    clip,
                );
                frame.text(
                    Font::mono(fonts.code),
                    (x + 14.0, ly + line_h - 4.0),
                    line,
                    p.text,
                    clip,
                );
            } else {
                frame.text(
                    Font::ui(fonts.ui),
                    (x + 12.0, ly + line_h - 4.0),
                    line,
                    p.text,
                    clip,
                );
            }
            ly += line_h;
        }
        if !output_lines.is_empty() {
            ly += 4.0;
            let box_h = output_lines.len() as f32 * mono_h + 6.0;
            frame.rect_clipped(
                Rect::new(x + 10.0, ly, w - 20.0, box_h),
                RADIUS_ROW,
                p.sidebar_bg,
                clip,
            );
            ly += 3.0;
            for line in &output_lines {
                frame.text(
                    Font::mono(fonts.code),
                    (x + 14.0, ly + mono_h - 4.0),
                    line,
                    p.text_muted,
                    clip,
                );
                ly += mono_h;
            }
        }
    }
    total_h
}

fn draw_inbox_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) {
    let main = state.layout.main.inset(1.0, 1.0);
    let hdr = Rect::new(main.x, main.y, main.w, PANE_HEADER_HEIGHT.min(main.h));
    let right_inset = if state.layout.diff.is_none() {
        (state.controls_right_inset - ISLAND_MARGIN).max(8.0)
    } else {
        12.0
    };
    frame.rect(
        Rect::new(
            hdr.x + 12.0,
            hdr.bottom() - 1.0,
            (hdr.w - 24.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.28),
    );
    frame.text(
        Font::ui(fonts.ui).bold(),
        (hdr.x + 16.0, fonts.ui_baseline(hdr, fonts.ui)),
        "Inbox",
        p.text,
        hdr,
    );

    let filter_label = if state.inbox_unread_only {
        "Unread"
    } else {
        "All"
    };
    let fw = frame.measure(Font::ui(fonts.ui_small), filter_label) + 18.0;
    let filter_rect = Rect::new(
        hdr.right() - right_inset - fw,
        hdr.y + 6.0,
        fw,
        BUTTON_SMALL,
    );
    draw_pill_button(
        frame,
        p,
        fonts,
        filter_rect,
        filter_label,
        state.inbox_unread_only,
        state.hover,
        hdr,
    );
    push_top_hit(out, filter_rect, HitTarget::ToggleInboxFilter);

    let has_unread = state
        .snapshot
        .inbox
        .iter()
        .any(|i| i.state == InboxState::Unread);
    if has_unread {
        let width = frame.measure(Font::ui(fonts.ui_small), "Read all") + 18.0;
        let read_all_rect = Rect::new(
            filter_rect.x - 6.0 - width,
            filter_rect.y,
            width,
            BUTTON_SMALL,
        );
        draw_pill_button(
            frame,
            p,
            fonts,
            read_all_rect,
            "Read all",
            false,
            state.hover,
            hdr,
        );
        push_top_hit(out, read_all_rect, HitTarget::InboxMarkAllRead);
    }

    let scroll_area = Rect::new(
        main.x,
        hdr.bottom(),
        main.w,
        (main.bottom() - hdr.bottom()).max(0.0),
    );
    let mut y = scroll_area.y + 12.0 - state.main_scroll;
    let card_x = scroll_area.x + 16.0;
    let card_w = (scroll_area.w - 32.0).max(80.0);

    let items: Vec<&InboxItem> = state
        .snapshot
        .inbox
        .iter()
        .filter(|i| !state.inbox_unread_only || i.state == InboxState::Unread)
        .filter(|i| i.state != InboxState::Archived)
        .collect();

    if items.is_empty() {
        let hint = "Inbox is clear.";
        let hw = frame.measure(Font::ui(fonts.ui), hint);
        frame.text(
            Font::ui(fonts.ui),
            (
                card_x + (card_w - hw) * 0.5,
                scroll_area.y + scroll_area.h * 0.45,
            ),
            hint,
            p.text_dim,
            scroll_area,
        );
    } else {
        for item in items {
            let card = Rect::new(card_x, y, card_w, 64.0);
            if card.bottom() >= scroll_area.y && card.y <= scroll_area.bottom() {
                draw_surface(
                    frame,
                    card,
                    p.group_bg,
                    p.border.alpha(0.35),
                    RADIUS_TAB,
                    scroll_area,
                );
                let accent = match item.kind {
                    InboxKind::ApprovalPending => p.warning,
                    InboxKind::ElicitationPending
                    | InboxKind::TurnCompleted
                    | InboxKind::BotItem => p.accent,
                    InboxKind::TurnFailed => p.error,
                };
                if item.state == InboxState::Unread {
                    frame.rect_clipped(
                        Rect::new(card.x + 10.0, card.y + 16.0, 6.0, 6.0),
                        3.0,
                        accent,
                        scroll_area,
                    );
                }
                let title = ellipsize(frame, &item.title, fonts.ui, (card.w - 220.0).max(40.0));
                frame.text(
                    Font::ui(fonts.ui).bold(),
                    (card.x + 22.0, card.y + 22.0),
                    &title,
                    p.text,
                    scroll_area,
                );
                let summary = ellipsize(
                    frame,
                    &item.summary,
                    fonts.ui_small,
                    (card.w - 220.0).max(40.0),
                );
                frame.text(
                    Font::ui(fonts.ui_small),
                    (card.x + 22.0, card.y + 42.0),
                    &summary,
                    p.text_muted,
                    scroll_area,
                );

                let open_btn = Rect::new(card.right() - 196.0, card.y + 20.0, 56.0, 24.0);
                let read_btn = Rect::new(card.right() - 134.0, card.y + 20.0, 56.0, 24.0);
                let arch_btn = Rect::new(card.right() - 72.0, card.y + 20.0, 60.0, 24.0);
                draw_pill_button(
                    frame,
                    p,
                    fonts,
                    open_btn,
                    "Open",
                    false,
                    state.hover,
                    scroll_area,
                );
                draw_pill_button(
                    frame,
                    p,
                    fonts,
                    read_btn,
                    "Read",
                    false,
                    state.hover,
                    scroll_area,
                );
                draw_pill_button(
                    frame,
                    p,
                    fonts,
                    arch_btn,
                    "Archive",
                    false,
                    state.hover,
                    scroll_area,
                );
                push_hit(
                    out,
                    open_btn,
                    scroll_area,
                    HitTarget::InboxJumpSession {
                        id: item.id.clone(),
                        session_id: item.session_id.clone(),
                    },
                );
                push_hit(
                    out,
                    read_btn,
                    scroll_area,
                    HitTarget::InboxMarkRead(item.id.clone()),
                );
                push_hit(
                    out,
                    arch_btn,
                    scroll_area,
                    HitTarget::InboxArchive(item.id.clone()),
                );
            }
            y += 72.0;
        }
    }

    let content_h = (y + state.main_scroll) - scroll_area.y + 12.0;
    out.main_max_scroll = (content_h - scroll_area.h).max(0.0);
}

fn draw_diff_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    area: Rect,
    out: &mut DrawOutput,
) {
    let inner = area.inset(1.0, 1.0);
    let hdr = Rect::new(inner.x, inner.y, inner.w, PANE_HEADER_HEIGHT.min(inner.h));
    let right_inset = (state.controls_right_inset - ISLAND_MARGIN).max(8.0);
    frame.rect(
        Rect::new(
            hdr.x + 12.0,
            hdr.bottom() - 1.0,
            (hdr.w - 24.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.28),
    );

    let base_ref = state
        .snapshot
        .diff_report
        .as_ref()
        .map_or("HEAD", |r| r.base_ref.as_str());
    frame.text(
        Font::ui(fonts.ui).bold(),
        (hdr.x + 12.0, fonts.ui_baseline(hdr, fonts.ui)),
        "Changes",
        p.text,
        hdr,
    );
    let bw = frame.measure(Font::ui(fonts.ui_small), base_ref) + 12.0;
    let badge = Rect::new(hdr.x + 74.0, hdr.y + 8.0, bw, 20.0);
    if badge.right() < hdr.right() - right_inset - 54.0 {
        frame.rect_clipped(badge, RADIUS_ROW - 1.0, p.group_bg, hdr);
        frame.text(
            Font::ui(fonts.ui_small),
            (badge.x + 6.0, fonts.ui_baseline(badge, fonts.ui_small)),
            base_ref,
            p.text_muted,
            hdr,
        );
    }

    let close_btn = Rect::new(
        hdr.right() - right_inset - BUTTON_SMALL,
        hdr.y + 6.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    draw_icon_btn(frame, p, close_btn, state.hover, hdr, |f, c, col, cl| {
        icons::close(f, c, 9.0, col, cl);
    });
    push_top_hit(out, close_btn, HitTarget::ToggleDiff);

    let rf = Rect::new(
        close_btn.x - 2.0 - BUTTON_SMALL,
        hdr.y + 6.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    draw_icon_btn(frame, p, rf, state.hover, hdr, |f, c, col, cl| {
        icons::refresh(f, c, col, cl);
    });
    push_top_hit(out, rf, HitTarget::RefreshDiff);

    // 文件变更列表
    let list_h = (inner.h * 0.34)
        .clamp(88.0, 210.0)
        .min((inner.h - hdr.h) * 0.5);
    let list_area = Rect::new(
        inner.x + 6.0,
        hdr.bottom() + 4.0,
        (inner.w - 12.0).max(0.0),
        list_h.max(0.0),
    );
    let mut fy = list_area.y;
    if let Some(report) = &state.snapshot.diff_report {
        if report.files.is_empty() {
            frame.text(
                Font::ui(fonts.ui_small),
                (list_area.x + 8.0, fy + 16.0),
                "Working tree clean",
                p.text_dim,
                list_area,
            );
        } else {
            for file in &report.files {
                let row = Rect::new(list_area.x, fy, list_area.w, TREE_ROW);
                if row.y > list_area.bottom() {
                    break;
                }
                let selected = state.selected_diff_file == Some(&file.full_path);
                if selected || row.contains(state.hover.0, state.hover.1) {
                    frame.rect_clipped(
                        row,
                        RADIUS_ROW,
                        if selected { p.selected } else { p.hover },
                        list_area,
                    );
                }
                let (tag, tag_col) = match file.change {
                    DiffChange::Added => ("A", p.git_added),
                    DiffChange::Modified => ("M", p.git_modified),
                    DiffChange::Deleted => ("D", p.git_deleted),
                    DiffChange::Renamed => ("R", p.git_modified),
                    DiffChange::Untracked => ("?", p.git_untracked),
                    DiffChange::Conflicted => ("!", p.git_conflict),
                };
                frame.text(
                    Font::mono(fonts.ui_small),
                    (row.x + 8.0, fonts.ui_baseline(row, fonts.ui_small)),
                    tag,
                    tag_col,
                    list_area,
                );

                let (add_txt, del_txt) = match (file.added, file.removed) {
                    (Some(a), Some(r)) => (format!("+{a}"), format!("-{r}")),
                    _ => ("bin".to_owned(), String::new()),
                };
                let del_w = if del_txt.is_empty() {
                    0.0
                } else {
                    frame.measure(Font::mono(fonts.ui_small), &del_txt) + 6.0
                };
                let add_w = frame.measure(Font::mono(fonts.ui_small), &add_txt);
                let rx = row.right() - 8.0;
                if !del_txt.is_empty() {
                    frame.text(
                        Font::mono(fonts.ui_small),
                        (rx - del_w + 6.0, fonts.ui_baseline(row, fonts.ui_small)),
                        &del_txt,
                        p.git_deleted,
                        list_area,
                    );
                }
                frame.text(
                    Font::mono(fonts.ui_small),
                    (rx - del_w - add_w, fonts.ui_baseline(row, fonts.ui_small)),
                    &add_txt,
                    p.git_added,
                    list_area,
                );

                let name = ellipsize(
                    frame,
                    &file.path,
                    fonts.ui_small,
                    (row.w - del_w - add_w - 38.0).max(20.0),
                );
                frame.text(
                    Font::ui(fonts.ui_small),
                    (row.x + 22.0, fonts.ui_baseline(row, fonts.ui_small)),
                    &name,
                    if selected { p.text } else { p.text_muted },
                    list_area,
                );
                push_hit(
                    out,
                    row,
                    list_area,
                    HitTarget::SelectDiffFile(file.full_path.clone()),
                );
                fy += TREE_ROW + 1.0;
            }
        }
    } else {
        frame.text(
            Font::ui(fonts.ui_small),
            (list_area.x + 8.0, fy + 16.0),
            "Select a project/worktree",
            p.text_dim,
            list_area,
        );
    }

    // 只读 Patch 内嵌圆角卡片
    let patch_box = Rect::new(
        inner.x + 6.0,
        list_area.bottom() + 6.0,
        (inner.w - 12.0).max(0.0),
        (inner.bottom() - list_area.bottom() - 12.0).max(0.0),
    );
    draw_surface(
        frame,
        patch_box,
        p.editor_bg,
        p.border.alpha(0.28),
        RADIUS_TAB,
        inner,
    );
    let patch_clip = patch_box.inset(1.0, 1.0);
    let mut py = patch_clip.y + 8.0 - state.diff_scroll;
    let line_h = fonts.mono_line_height.max(15.0);
    if let Some(diff) = &state.snapshot.file_diff {
        for line in diff.patch.lines() {
            if py + line_h >= patch_clip.y && py <= patch_clip.bottom() {
                let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") {
                    (Some(p.diff_added.line), p.text)
                } else if line.starts_with('-') && !line.starts_with("---") {
                    (Some(p.diff_deleted.line), p.text)
                } else if line.starts_with("@@") {
                    (Some(p.diff_modified.head), p.accent)
                } else {
                    (None, p.text_muted)
                };
                if let Some(c) = bg {
                    frame.rect_clipped(
                        Rect::new(patch_clip.x, py, patch_clip.w, line_h),
                        0.0,
                        c,
                        patch_clip,
                    );
                }
                frame.text(
                    Font::mono(fonts.code),
                    (patch_clip.x + 8.0, py + line_h - 4.0),
                    line,
                    fg,
                    patch_clip,
                );
            }
            py += line_h;
        }
        if diff.truncated {
            frame.text(
                Font::ui(fonts.ui_small),
                (patch_clip.x + 8.0, py + line_h - 4.0),
                "[truncated at 512 KiB]",
                p.warning,
                patch_clip,
            );
            py += line_h;
        }
    } else {
        frame.text(
            Font::ui(fonts.ui_small),
            (patch_clip.x + 10.0, patch_clip.y + 20.0),
            "Click a file above to preview",
            p.text_dim,
            patch_clip,
        );
    }
    let content_h = (py + state.diff_scroll) - patch_clip.y + 10.0;
    out.diff_max_scroll = (content_h - patch_clip.h).max(0.0);
}

fn draw_status_bar(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) {
    let bar = state.layout.status_bar;
    let mut lx = bar.x + 10.0;

    // 左侧：设置齿轮、代理状态图标与额度条。
    let gear_rect = Rect::new(lx, bar.y + 2.0, 22.0, 22.0);
    draw_tiny_icon(frame, p, gear_rect, state.hover, bar, |f, c, col, cl| {
        icons::gear(f, c, col, cl);
    });
    out.hits.push(HitRegion {
        rect: gear_rect,
        target: HitTarget::OpenSettings,
    });
    lx = gear_rect.right() + 6.0;

    if let Some(proxy) = state.proxy {
        let proxy_rect = Rect::new(gear_rect.right() + 4.0, bar.y + 2.0, 22.0, 22.0);
        let hovered = proxy_rect.contains(state.hover.0, state.hover.1);
        if hovered {
            frame.rect_clipped(proxy_rect, RADIUS_ROW - 1.0, p.hover, bar);
        }
        let (icon_color, dot_color) = match proxy {
            ShellProxyStatus::Connected => (p.accent, Some(p.accent)),
            ShellProxyStatus::Connecting => (p.warning, Some(p.warning)),
            ShellProxyStatus::Failed => (p.error, Some(p.error)),
            ShellProxyStatus::DefaultNetwork | ShellProxyStatus::Stopped => (p.text_muted, None),
            ShellProxyStatus::Active => {
                (if hovered { p.text } else { p.text_muted }, Some(p.accent))
            }
        };
        let center = (
            proxy_rect.x + proxy_rect.w * 0.5,
            proxy_rect.y + proxy_rect.h * 0.5,
        );
        icons::globe(frame, center, 0.92, icon_color, bar);
        if let Some(dot) = dot_color {
            let dot_r = 2.5;
            let dot_rect = Rect::new(
                center.0 + 4.5 - dot_r,
                center.1 + 4.5 - dot_r,
                dot_r * 2.0,
                dot_r * 2.0,
            );
            frame.rect_clipped(dot_rect, dot_r, dot, bar);
        }
        out.proxy_status_rect = Some(proxy_rect);
        out.hits.push(HitRegion {
            rect: proxy_rect,
            target: HitTarget::ToggleProxyMenu,
        });
        lx = proxy_rect.right() + 6.0;
    }

    if !state.agent_quotas.is_empty() {
        let sep_x = lx;
        frame.rect_clipped(
            Rect::new(sep_x, bar.y + 6.0, 1.0, (bar.h - 12.0).max(0.0)),
            0.0,
            p.border.alpha(0.45),
            bar,
        );
        lx += 7.0;

        let font = Font::ui(fonts.ui_small);
        let strip_x = lx;
        let mut chip_x = lx;
        let max_strip_right = (bar.right() - 260.0).max(lx + 80.0);
        for snap in state.agent_quotas {
            let summary = compact_quota_label(snap, state.now_secs);
            let label = summary.0;
            let fg = quota_tint(p, summary.1);
            let chip_w = 18.0 + frame.measure(font, &label) + 10.0;
            if chip_x + chip_w > max_strip_right {
                break;
            }
            let chip = Rect::new(chip_x, bar.y + 3.0, chip_w, 20.0);
            let hovered = chip.contains(state.hover.0, state.hover.1);
            draw_winc_button(frame, p, chip, bar, hovered, state.quota_popover_open);
            draw_client_icon(
                frame,
                snap.backend.key(),
                (chip.x + 11.0, chip.y + chip.h * 0.5),
                12.0,
                if hovered || state.quota_popover_open {
                    p.text
                } else {
                    p.text_muted
                },
                bar,
            );
            frame.text(
                font,
                (chip.x + 21.0, fonts.ui_baseline(chip, fonts.ui_small)),
                &label,
                if hovered || state.quota_popover_open {
                    p.text
                } else {
                    fg
                },
                chip,
            );
            out.hits.push(HitRegion {
                rect: chip,
                target: HitTarget::ToggleQuotaPopover,
            });
            chip_x += chip_w + 4.0;
        }
        if chip_x > strip_x {
            out.quota_anchor_rect = Some(Rect::new(
                strip_x,
                bar.y + 3.0,
                chip_x - strip_x - 4.0,
                20.0,
            ));
            lx = chip_x;
        }
    }

    // 右侧（从右向左）：右边栏开关、底部 Git 面板开关、Git 分支状态、锁定/解锁、未读角标
    let right_clip = Rect::new(
        (lx + 6.0).min(bar.right()),
        bar.y,
        (bar.right() - (lx + 6.0)).max(0.0),
        bar.h,
    );
    let mut rx = bar.right() - 10.0;

    // 右栏原生终端入口。
    let terminal_rect = Rect::new(rx - 22.0, bar.y + 3.0, 22.0, 20.0);
    let terminal_on = state.diff_open && state.right_mode == RightPaneMode::Terminal;
    let hovered = terminal_rect.contains(state.hover.0, state.hover.1);
    draw_winc_button(frame, p, terminal_rect, right_clip, hovered, terminal_on);
    icons::terminal(
        frame,
        (terminal_rect.x + 11.0, terminal_rect.y + 10.0),
        if terminal_on || hovered {
            p.text
        } else {
            p.text_muted
        },
        right_clip,
    );
    push_hit(out, terminal_rect, right_clip, HitTarget::ToggleTerminal);
    rx = terminal_rect.x - 6.0;

    // 右边栏（文件 / 搜索 / Git 功能区）开关图标
    let panel_rect = Rect::new(rx - 22.0, bar.y + 3.0, 22.0, 20.0);
    let panel_hovered = panel_rect.contains(state.hover.0, state.hover.1);
    draw_winc_button(
        frame,
        p,
        panel_rect,
        right_clip,
        panel_hovered,
        state.diff_open,
    );
    icons::panel(
        frame,
        (
            panel_rect.x + panel_rect.w * 0.5,
            panel_rect.y + panel_rect.h * 0.5,
        ),
        true,
        if state.diff_open || panel_hovered {
            p.text
        } else {
            p.text_muted
        },
        right_clip,
    );
    push_hit(out, panel_rect, right_clip, HitTarget::ToggleDiff);
    rx = panel_rect.x - 6.0;

    // 底部 Git 日志面板开关图标
    if state.git.panel_available {
        let git_panel_rect = Rect::new(rx - 22.0, bar.y + 3.0, 22.0, 20.0);
        let hovered = git_panel_rect.contains(state.hover.0, state.hover.1);
        draw_winc_button(
            frame,
            p,
            git_panel_rect,
            right_clip,
            hovered,
            state.git.panel_open,
        );
        icons::history(
            frame,
            (
                git_panel_rect.x + git_panel_rect.w * 0.5,
                git_panel_rect.y + git_panel_rect.h * 0.5,
            ),
            if state.git.panel_open || hovered {
                p.text
            } else {
                p.text_muted
            },
            right_clip,
        );
        push_hit(out, git_panel_rect, right_clip, HitTarget::ToggleGitPanel);
        rx = git_panel_rect.x - 6.0;
    }

    // 单进程内嵌派工 IPC 开关（小圆点 + IPC，点击即时启停并持久化到 ade-state.json）
    {
        let font = Font::ui(fonts.ui_small);
        let label = "IPC";
        let pill_w = 16.0 + frame.measure(font, label) + 8.0;
        let pill = Rect::new(rx - pill_w, bar.y + 3.0, pill_w, 20.0);
        let hovered = pill.contains(state.hover.0, state.hover.1);
        draw_winc_button(frame, p, pill, right_clip, hovered, false);
        let dot_color = if state.ipc_active {
            p.accent
        } else {
            p.text_dim
        };
        frame.rect_clipped(
            Rect::new(pill.x + 7.0, pill.y + 7.0, 6.0, 6.0),
            3.0,
            dot_color,
            right_clip,
        );
        frame.text(
            font,
            (pill.x + 17.0, fonts.ui_baseline(pill, fonts.ui_small)),
            label,
            if state.ipc_active || hovered {
                p.text
            } else {
                p.text_muted
            },
            right_clip,
        );
        push_hit(out, pill, right_clip, HitTarget::ToggleIpc);
        rx = pill.x - 6.0;
    }

    // Git 分支状态按钮（分支图标 + 分支名 + 领先/落后提交数 + 进行中操作 + 下拉箭头）
    if let Some(branch) = state.git.branch.as_deref() {
        let font = Font::ui(fonts.ui_small);
        let space_w = frame.measure(font, " ");
        let behind_txt = (state.git.behind > 0).then(|| format!("↓{}", state.git.behind));
        let ahead_txt = (state.git.ahead > 0).then(|| format!("↑{}", state.git.ahead));
        let activity_txt = state.git.activity.as_deref().map(|act| format!(" · {act}"));
        let mut content_w = frame.measure(font, branch);
        if let Some(txt) = behind_txt.as_deref() {
            content_w += space_w + frame.measure(font, txt);
        }
        if let Some(txt) = ahead_txt.as_deref() {
            content_w += space_w + frame.measure(font, txt);
        }
        if let Some(txt) = activity_txt.as_deref() {
            content_w += frame.measure(font, txt);
        }
        let icon_pad_l = 18.0;
        let chevron_pad_r = 16.0;
        let branch_w = icon_pad_l + content_w + chevron_pad_r;
        let branch_rect = Rect::new(rx - branch_w, bar.y + 3.0, branch_w, 20.0);
        let hovered = branch_rect.contains(state.hover.0, state.hover.1);
        let active = state.git.branch_picker_open;
        draw_winc_button(frame, p, branch_rect, right_clip, hovered, active);
        let fg = if active || hovered {
            p.text
        } else {
            p.text_muted
        };
        let cy = branch_rect.y + branch_rect.h * 0.5;
        let base_y = fonts.ui_baseline(branch_rect, fonts.ui_small);
        icons::branch_small(frame, (branch_rect.x + 9.0, cy), fg, right_clip);
        let mut tx = branch_rect.x + icon_pad_l;
        frame.text(font, (tx, base_y), branch, fg, right_clip);
        tx += frame.measure(font, branch);
        if let Some(txt) = behind_txt.as_deref() {
            tx += space_w;
            frame.text(font, (tx, base_y), txt, p.git_modified, right_clip);
            tx += frame.measure(font, txt);
        }
        if let Some(txt) = ahead_txt.as_deref() {
            tx += space_w;
            frame.text(font, (tx, base_y), txt, p.git_added, right_clip);
            tx += frame.measure(font, txt);
        }
        if let Some(txt) = activity_txt.as_deref() {
            frame.text(font, (tx, base_y), txt, fg, right_clip);
        }
        icons::chevron(
            frame,
            (branch_rect.right() - 8.0, cy),
            5.5,
            icons::Direction::Down,
            p.text_dim,
            right_clip,
        );
        let visible_branch = branch_rect.intersect(right_clip);
        if visible_branch.w > 0.0 && visible_branch.h > 0.0 {
            out.git_branch_rect = Some(visible_branch);
            out.hits.push(HitRegion {
                rect: visible_branch,
                target: HitTarget::ToggleGitBranchPicker,
            });
        }
        rx = branch_rect.x - 6.0;
    }

    if let Some(lock) = state.editor_lock {
        let label = if lock.locked {
            "已锁定"
        } else {
            "已解锁"
        };
        let lw = frame.measure(Font::ui(fonts.ui_small), label);
        let lock_w = lw + 26.0;
        let lock_rect = Rect::new(rx - lock_w, bar.y + 3.0, lock_w, 20.0);
        let hovered = lock_rect.contains(state.hover.0, state.hover.1);
        draw_winc_button(frame, p, lock_rect, right_clip, hovered, lock.locked);
        let fg = if lock.locked || hovered {
            p.text
        } else {
            p.text_muted
        };
        icons::status_lock(
            frame,
            (lock_rect.x + 11.0, lock_rect.y + lock_rect.h * 0.5),
            !lock.locked,
            fg,
            right_clip,
        );
        frame.text(
            Font::ui(fonts.ui_small),
            (
                lock_rect.x + 20.0,
                fonts.ui_baseline(lock_rect, fonts.ui_small),
            ),
            label,
            fg,
            right_clip,
        );
        push_hit(out, lock_rect, right_clip, HitTarget::ToggleEditorLock);
    }
}

fn draw_surface(
    frame: &mut Frame<'_>,
    rect: Rect,
    fill: Color,
    edge: Color,
    radius: f32,
    clip: Rect,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    frame.rect_clipped(rect, radius, edge, clip);
    frame.rect_clipped(rect.inset(1.0, 1.0), (radius - 1.0).max(0.0), fill, clip);
}

fn draw_icon_btn(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    hover: (f32, f32),
    clip: Rect,
    draw_icon: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let hovered = rect.contains(hover.0, hover.1);
    if hovered {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }
    draw_icon(
        frame,
        (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
        if hovered { p.text } else { p.text_muted },
        clip,
    );
}

fn draw_tiny_icon(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    hover: (f32, f32),
    clip: Rect,
    draw_icon: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let hovered = rect.contains(hover.0, hover.1);
    if hovered {
        frame.rect_clipped(rect, RADIUS_ROW - 1.0, p.hover, clip);
    }
    draw_icon(
        frame,
        (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
        if hovered { p.text } else { p.text_muted },
        clip,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    label: &str,
    primary: bool,
    hover: (f32, f32),
    clip: Rect,
) {
    let hovered = rect.contains(hover.0, hover.1);
    let bg = if primary {
        p.accent_fill
    } else if hovered {
        p.hover
    } else {
        p.group_bg
    };
    let fg = if primary { p.text_on_accent } else { p.text };
    if primary {
        frame.rect_clipped(rect, RADIUS_ROW, bg, clip);
    } else {
        draw_surface(frame, rect, bg, p.border.alpha(0.35), RADIUS_ROW, clip);
    }
    let tw = frame.measure(Font::ui(fonts.ui_small), label);
    frame.text(
        Font::ui(fonts.ui_small),
        (
            rect.x + (rect.w - tw) * 0.5,
            fonts.ui_baseline(rect, fonts.ui_small),
        ),
        label,
        fg,
        clip,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_text_field_single(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    field: &TextField,
    placeholder: &str,
    focused: bool,
    preedit: Option<&str>,
    clip: Rect,
) -> Option<Rect> {
    let edge = if focused {
        p.accent.alpha(0.6)
    } else {
        p.border.alpha(0.4)
    };
    draw_surface(frame, rect, p.editor_bg, edge, RADIUS_ROW - 1.0, clip);
    let text = field.text();
    let display = if text.is_empty() && preedit.is_none() {
        placeholder
    } else {
        text
    };
    let color = if text.is_empty() && preedit.is_none() {
        p.text_dim
    } else {
        p.text
    };
    let tx = rect.x + 7.0;
    let baseline = fonts.ui_baseline(rect, fonts.ui_small);
    let _ = frame.text(
        Font::ui(fonts.ui_small),
        (tx, baseline),
        display,
        color,
        rect,
    );
    let mut cx = if text.is_empty() {
        tx
    } else {
        tx + frame.measure(
            Font::ui(fonts.ui_small),
            &text[..field.caret().min(text.len())],
        )
    };
    if let Some(ime) = preedit {
        cx = frame.text(
            Font::ui(fonts.ui_small),
            (cx, baseline),
            ime,
            p.accent,
            rect,
        );
    }
    if focused {
        let caret = Rect::new(cx, rect.y + 4.0, 1.5, (rect.h - 8.0).max(8.0));
        frame.rect_clipped(caret, 0.0, p.accent, clip);
        return Some(caret);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn draw_text_field_multiline(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    field: &TextField,
    placeholder: &str,
    focused: bool,
    preedit: Option<&str>,
    clip: Rect,
) -> Option<Rect> {
    let line_h = fonts.ui_line_height.max(17.0);
    let tx = rect.x;
    let mut ty = rect.y;
    let text = field.text();
    if text.is_empty() && preedit.is_none() {
        frame.text(
            Font::ui(fonts.ui),
            (tx, ty + line_h - 4.0),
            placeholder,
            p.text_dim,
            clip,
        );
        if focused {
            let caret = Rect::new(tx, ty + 2.0, 1.5, line_h - 4.0);
            frame.rect_clipped(caret, 0.0, p.accent, clip);
            return Some(caret);
        }
        return None;
    }

    let caret_pos = field.caret().min(text.len());
    let before_caret = &text[..caret_pos];
    let caret_line_idx = before_caret.matches('\n').count();
    let caret_col_str = before_caret.rsplit('\n').next().unwrap_or("");
    let mut caret_rect = None;

    for (idx, line) in text.split('\n').enumerate() {
        if ty + line_h > rect.bottom() {
            break;
        }
        frame.text(
            Font::ui(fonts.ui),
            (tx, ty + line_h - 4.0),
            line,
            p.text,
            clip,
        );
        if focused && idx == caret_line_idx {
            let mut cx = tx + frame.measure(Font::ui(fonts.ui), caret_col_str);
            if let Some(ime) = preedit {
                cx = frame.text(
                    Font::ui(fonts.ui),
                    (cx, ty + line_h - 4.0),
                    ime,
                    p.accent,
                    clip,
                );
            }
            let c = Rect::new(cx, ty + 2.0, 1.5, line_h - 4.0);
            frame.rect_clipped(c, 0.0, p.accent, clip);
            caret_rect = Some(c);
        }
        ty += line_h;
    }
    caret_rect
}

fn push_top_hit(out: &mut DrawOutput, rect: Rect, target: HitTarget) {
    if rect.y < DRAG_STRIP_HEIGHT {
        out.caption_excludes.push(rect);
    }
    out.hits.push(HitRegion { rect, target });
}

fn push_hit(out: &mut DrawOutput, rect: Rect, clip: Rect, target: HitTarget) {
    let visible = rect.intersect(clip);
    if visible.w > 0.0 && visible.h > 0.0 {
        out.hits.push(HitRegion {
            rect: visible,
            target,
        });
    }
}

fn ellipsize(frame: &mut Frame<'_>, text: &str, size: f32, max_w: f32) -> String {
    if frame.measure(Font::ui(size), text) <= max_w {
        return text.to_owned();
    }
    let ellipsis = "…";
    let mut out = String::new();
    for ch in text.chars() {
        let mut next = out.clone();
        next.push(ch);
        next.push_str(ellipsis);
        if frame.measure(Font::ui(size), &next) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push_str(ellipsis);
    out
}

fn wrap_lines(frame: &mut Frame<'_>, text: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for ch in raw.chars() {
            let mut next = cur.clone();
            next.push(ch);
            if !cur.is_empty() && frame.measure(Font::ui(size), &next) > max_w {
                lines.push(cur);
                cur = String::new();
            }
            cur.push(ch);
        }
        lines.push(cur);
    }
    lines
}

const BOT_MODAL_PROMPT_LINES: usize = 3;
const BOT_MODAL_TOP_PAD: f32 = 14.0;
const BOT_MODAL_BOTTOM_PAD: f32 = 14.0;
const BOT_MODAL_HEADER_STEP: f32 = 32.0;
const BOT_MODAL_NAME_STEP: f32 = 58.0;
const BOT_MODAL_AVATAR_STEP: f32 = 18.0 + 38.0;
const BOT_MODAL_COLOR_STEP: f32 = 18.0 + 34.0;
const BOT_MODAL_CLIENT_STEP: f32 = 18.0 + 38.0;
const BOT_MODAL_PROMPT_LABEL_STEP: f32 = 18.0;
const BOT_MODAL_PROMPT_GAP: f32 = 10.0;
const BOT_MODAL_DIR_STEP: f32 = 34.0;
const BOT_MODAL_MEMORY_STEP: f32 = 36.0;
const BOT_MODAL_ACTIONS_H: f32 = 28.0;

fn bot_modal_prompt_line_height(fonts: ShellFonts) -> f32 {
    (fonts.ui_line_height - 1.0).max(17.0)
}

fn bot_modal_prompt_height(fonts: ShellFonts) -> f32 {
    (BOT_MODAL_PROMPT_LINES as f32 * bot_modal_prompt_line_height(fonts) + 12.0).ceil()
}

fn bot_modal_height(prompt_h: f32) -> f32 {
    BOT_MODAL_TOP_PAD
        + BOT_MODAL_HEADER_STEP
        + BOT_MODAL_NAME_STEP
        + BOT_MODAL_AVATAR_STEP
        + BOT_MODAL_COLOR_STEP
        + BOT_MODAL_CLIENT_STEP
        + BOT_MODAL_PROMPT_LABEL_STEP
        + prompt_h
        + BOT_MODAL_PROMPT_GAP
        + BOT_MODAL_DIR_STEP
        + BOT_MODAL_MEMORY_STEP
        + BOT_MODAL_ACTIONS_H
        + BOT_MODAL_BOTTOM_PAD
}

#[allow(clippy::too_many_arguments)]
fn draw_text_field_boxed_multiline(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    field: &TextField,
    placeholder: &str,
    focused: bool,
    preedit: Option<&str>,
    clip: Rect,
) -> Option<Rect> {
    let edge = if focused {
        p.accent.alpha(0.6)
    } else {
        p.border.alpha(0.4)
    };
    draw_surface(frame, rect, p.editor_bg, edge, RADIUS_ROW - 1.0, clip);

    let font_size = fonts.ui_small;
    let line_h = bot_modal_prompt_line_height(fonts);
    let inner = Rect::new(
        rect.x + 7.0,
        rect.y + 6.0,
        (rect.w - 14.0).max(20.0),
        (rect.h - 12.0).max(line_h),
    );
    let inner_clip = inner.intersect(clip);
    let max_rows = (inner.h / line_h).floor().max(1.0) as usize;
    let text = field.text();
    let baseline_offset = (line_h - 4.0).max(font_size);

    if text.is_empty() {
        if let Some(ime) = preedit {
            let cx = frame.text(
                Font::ui(font_size),
                (inner.x, inner.y + baseline_offset),
                ime,
                p.accent,
                inner_clip,
            );
            if focused {
                let caret = Rect::new(cx, inner.y + 2.0, 1.5, (line_h - 4.0).max(8.0));
                frame.rect_clipped(caret, 0.0, p.accent, rect);
                return Some(caret);
            }
            return None;
        }
        let ph_lines = wrap_lines(frame, placeholder, font_size, inner.w);
        for (idx, line) in ph_lines.iter().take(max_rows).enumerate() {
            let ty = inner.y + idx as f32 * line_h;
            frame.text(
                Font::ui(font_size),
                (inner.x, ty + baseline_offset),
                line,
                p.text_dim,
                inner_clip,
            );
        }
        if focused {
            let caret = Rect::new(inner.x, inner.y + 2.0, 1.5, (line_h - 4.0).max(8.0));
            frame.rect_clipped(caret, 0.0, p.accent, rect);
            return Some(caret);
        }
        return None;
    }

    struct WrappedSpan<'a> {
        text: &'a str,
        start: usize,
        end: usize,
    }

    let mut spans: Vec<WrappedSpan<'_>> = Vec::new();
    let mut para_start = 0usize;
    for raw in text.split('\n') {
        if raw.is_empty() {
            spans.push(WrappedSpan {
                text: "",
                start: para_start,
                end: para_start,
            });
        } else {
            let mut seg_start = 0usize;
            for (ci, ch) in raw.char_indices() {
                let next_end = ci + ch.len_utf8();
                if ci > seg_start
                    && frame.measure(Font::ui(font_size), &raw[seg_start..next_end]) > inner.w
                {
                    spans.push(WrappedSpan {
                        text: &raw[seg_start..ci],
                        start: para_start + seg_start,
                        end: para_start + ci,
                    });
                    seg_start = ci;
                }
            }
            spans.push(WrappedSpan {
                text: &raw[seg_start..],
                start: para_start + seg_start,
                end: para_start + raw.len(),
            });
        }
        para_start += raw.len() + 1;
    }

    let caret_pos = field.caret().min(text.len());
    let mut caret_row = spans.len().saturating_sub(1);
    for (idx, span) in spans.iter().enumerate() {
        if caret_pos >= span.start && caret_pos <= span.end {
            caret_row = idx;
        }
    }
    let first_row = if focused {
        caret_row.saturating_sub(max_rows.saturating_sub(1))
    } else {
        0
    };

    let mut caret_rect = None;
    for (visible_idx, (row_idx, span)) in spans
        .iter()
        .enumerate()
        .skip(first_row)
        .take(max_rows)
        .enumerate()
    {
        let ty = inner.y + visible_idx as f32 * line_h;
        if focused && row_idx == caret_row {
            let split = (caret_pos.saturating_sub(span.start)).min(span.text.len());
            let (before, after) = span.text.split_at(split);
            let mut cx = inner.x;
            if !before.is_empty() {
                cx = frame.text(
                    Font::ui(font_size),
                    (cx, ty + baseline_offset),
                    before,
                    p.text,
                    inner_clip,
                );
            }
            if let Some(ime) = preedit {
                cx = frame.text(
                    Font::ui(font_size),
                    (cx, ty + baseline_offset),
                    ime,
                    p.accent,
                    inner_clip,
                );
            }
            let c = Rect::new(cx, ty + 2.0, 1.5, (line_h - 4.0).max(8.0));
            frame.rect_clipped(c, 0.0, p.accent, rect);
            caret_rect = Some(c);
            if !after.is_empty() {
                let _ = frame.text(
                    Font::ui(font_size),
                    (cx, ty + baseline_offset),
                    after,
                    p.text,
                    inner_clip,
                );
            }
        } else if !span.text.is_empty() {
            let _ = frame.text(
                Font::ui(font_size),
                (inner.x, ty + baseline_offset),
                span.text,
                p.text,
                inner_clip,
            );
        }
    }
    caret_rect
}

fn draw_bot_sync_modal(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    modal: &BotSyncModalState<'_>,
    out: &mut DrawOutput,
) {
    let bounds = state.layout.bounds;
    frame.rect_clipped(bounds, 0.0, Color::hex(0x000000).alpha(0.45), bounds);
    out.hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::BotSyncCancel,
    });
    let w = 540.0_f32.min((bounds.w - 24.0).max(260.0));
    let h = 420.0_f32.min((bounds.h - 24.0).max(280.0));
    let card = Rect::new(
        bounds.x + (bounds.w - w) * 0.5,
        bounds.y + (bounds.h - h) * 0.5,
        w,
        h,
    );
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_ISLAND, bounds);
    out.hits.push(HitRegion {
        rect: card,
        target: HitTarget::ClosePopovers,
    });
    let x = card.x + 18.0;
    let y = card.y + 18.0;
    frame.text(
        Font::ui(fonts.ui + 1.0).bold(),
        (x, y + 16.0),
        "Bot 同步设置",
        p.text,
        card,
    );
    let tab = Rect::new(card.right() - 130., y, 110., 24.);
    frame.text(
        Font::ui(fonts.ui_small),
        (tab.x, y + 16.),
        if modal.buttons.is_empty() {
            "自动维护 →"
        } else {
            "← 同步设置"
        },
        p.text,
        card,
    );
    out.hits.push(HitRegion {
        rect: tab,
        target: HitTarget::Maintenance(99),
    });
    if !modal.buttons.is_empty() {
        let col = (w - 36.) / 3.;
        let step = (h - 108.) / 9.;
        for (i, label) in modal.buttons.iter().enumerate() {
            let rect = if i < 13 {
                Rect::new(
                    x + (i % 3) as f32 * col,
                    y + 32. + (i / 3) as f32 * step,
                    col - 4.,
                    step - 4.,
                )
            } else {
                Rect::new(x, y + 32. + (i - 8) as f32 * step, w - 36., step)
            };
            if i < 13 {
                draw_surface(frame, rect, p.editor_bg, p.border, 5., card);
                out.hits.push(HitRegion {
                    rect,
                    target: HitTarget::Maintenance(i),
                })
            }
            frame.text(
                Font::ui(fonts.ui_small),
                (rect.x + 4., fonts.ui_baseline(rect, fonts.ui_small)),
                label,
                p.text,
                rect,
            );
        }
        for (offset, label, target) in [
            (0., "关闭", HitTarget::BotSyncCancel),
            (140., "保存并同步", HitTarget::BotSyncSave),
        ] {
            let rect = Rect::new(x + offset, card.bottom() - 44., 120., 30.);
            draw_surface(frame, rect, p.editor_bg, p.border, 5., card);
            frame.text(
                Font::ui(fonts.ui_small),
                (rect.x + 8., fonts.ui_baseline(rect, fonts.ui_small)),
                label,
                p.text,
                card,
            );
            out.hits.push(HitRegion { rect, target });
        }
        return;
    }
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 48.0),
        "GitHub 仓库地址（留空则使用本地共享目录）",
        p.text_muted,
        card,
    );
    let input = Rect::new(x, y + 58.0, w - 36.0, 32.0);
    let focused = state.focus == FocusTarget::BotSyncUrl;
    let caret = draw_text_field_single(
        frame,
        p,
        fonts,
        input,
        modal.url,
        "https://... / git@... / file://...",
        focused,
        if focused { state.ime_preedit } else { None },
        card,
    );
    if focused {
        out.ime_cursor = caret;
    }
    out.hits.push(HitRegion {
        rect: input,
        target: HitTarget::BotSyncUrlInput,
    });
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 116.0),
        "本地目录",
        p.text_muted,
        card,
    );
    let root = modal
        .root
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            format!(
                "默认：{}",
                winc_ade_runtime::resolve_bots_root(None).display()
            )
        });
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 141.0),
        &root,
        p.text,
        Rect::new(x, y + 122.0, (w - 200.0).max(60.0), 27.0),
    );
    let auto = if modal.auto_sync {
        "☑ 自动同步（启动/刷新时自动拉取并自动提交推送）"
    } else {
        "☐ 自动同步（启动/刷新时自动拉取并自动提交推送）"
    };
    let toggle = Rect::new(x, y + 169.0, w - 36.0, 28.0);
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 188.0),
        auto,
        p.text,
        toggle,
    );
    out.hits.push(HitRegion {
        rect: toggle,
        target: HitTarget::BotSyncToggleAuto,
    });
    // Saved-configuration status block; the draft fields above only apply after saving.
    for (i, (label, value)) in [
        ("当前策略：", modal.policy.as_str()),
        ("同步状态：", modal.phase.as_str()),
        ("上次成功：", modal.last_success.as_str()),
    ]
    .into_iter()
    .enumerate()
    {
        let line = format!("{label}{value}");
        frame.text(
            Font::ui(fonts.ui_small),
            (x, y + 218.0 + i as f32 * 18.0),
            &line,
            p.text,
            card,
        );
    }
    let status = modal.status.unwrap_or("");
    // Wrap diagnostics so long Git messages remain readable inside the card.
    for (i, text) in wrap_lines(frame, status, fonts.ui_small, (w - 36.0).max(1.0))
        .iter()
        .take(3)
        .enumerate()
    {
        frame.text(
            Font::ui(fonts.ui_small),
            (x, y + 278.0 + i as f32 * 16.0),
            text,
            p.text_muted,
            card,
        );
    }
    for (rect, label, target, enabled) in [
        (
            Rect::new(card.right() - 170.0, y + 123.0, 90.0, 28.0),
            "选择目录",
            HitTarget::BotSyncPickFolder,
            !modal.in_flight,
        ),
        (
            Rect::new(card.right() - 72.0, y + 123.0, 54.0, 28.0),
            "默认",
            HitTarget::BotSyncUseDefaultFolder,
            !modal.in_flight,
        ),
        (
            Rect::new(x, card.bottom() - 48.0, 112.0, 30.0),
            modal.refresh_label,
            HitTarget::RefreshBotsFromRoot,
            !modal.in_flight,
        ),
        (
            Rect::new(card.right() - 202.0, card.bottom() - 48.0, 70.0, 30.0),
            "关闭",
            HitTarget::BotSyncCancel,
            true,
        ),
        (
            Rect::new(card.right() - 124.0, card.bottom() - 48.0, 106.0, 30.0),
            "保存并同步",
            HitTarget::BotSyncSave,
            !modal.in_flight,
        ),
    ] {
        draw_surface(frame, rect, p.editor_bg, p.border, 5.0, card);
        frame.text(
            Font::ui(fonts.ui_small),
            (rect.x + 8.0, fonts.ui_baseline(rect, fonts.ui_small)),
            label,
            if enabled { p.text } else { p.text_muted },
            card,
        );
        if enabled {
            out.hits.push(HitRegion { rect, target });
        }
    }
}

fn draw_bot_modal(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    modal: &BotModalState<'_>,
    out: &mut DrawOutput,
) {
    let bounds = state.layout.bounds;
    // 半透明遮罩拦截背景点击
    frame.rect_clipped(bounds, 0.0, Color::hex(0x000000).alpha(0.45), bounds);
    out.hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::CloseBotModal,
    });

    let prompt_h = bot_modal_prompt_height(fonts);
    let mw = 420.0_f32.min((bounds.w - 32.0).max(260.0));
    let mh = bot_modal_height(prompt_h).min((bounds.h - 24.0).max(240.0));
    let card = Rect::new(
        bounds.x + (bounds.w - mw) * 0.5,
        bounds.y + (bounds.h - mh) * 0.5,
        mw,
        mh,
    );
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_ISLAND, bounds);
    // 防止点击卡片空白处穿透关闭弹窗
    out.hits.push(HitRegion {
        rect: card,
        target: HitTarget::ClosePopovers,
    });

    let pad = 18.0;
    let iw = card.w - pad * 2.0;
    let mut y = card.y + BOT_MODAL_TOP_PAD;

    let hdr = Rect::new(card.x + pad, y, iw, 24.0);
    frame.text(
        Font::ui(fonts.ui + 1.0).bold(),
        (hdr.x, fonts.ui_baseline(hdr, fonts.ui + 1.0)),
        if modal.editing {
            "编辑 / 重命名 Bot"
        } else {
            "新建 Bot"
        },
        p.text,
        card,
    );
    let close_r = Rect::new(hdr.right() - 22.0, hdr.y + 2.0, 20.0, 20.0);
    draw_tiny_icon(frame, p, close_r, state.hover, card, |f, c, col, cl| {
        icons::close(f, c, 8.0, col, cl);
    });
    out.hits.push(HitRegion {
        rect: close_r,
        target: HitTarget::CloseBotModal,
    });
    y += 32.0;

    // 头像实时预览 + 名称输入框
    let preview_name = if modal.name.text().trim().is_empty() {
        "小秘书"
    } else {
        modal.name.text().trim()
    };
    let active_color_slot = modal
        .color
        .map(usize::from)
        .unwrap_or_else(|| badge_slot_hash(preview_name, p.badges.len()))
        % p.badges.len();
    let preview_r = Rect::new(card.x + pad, y + 2.0, 44.0, 44.0);
    draw_bot_avatar(
        frame,
        p,
        fonts,
        preview_name,
        modal.avatar,
        Some(active_color_slot as u8),
        preview_r,
        10.0,
        fonts.ui + 4.0,
        card,
    );
    let name_x = preview_r.right() + 12.0;
    let name_w = (iw - 56.0).max(80.0);
    frame.text(
        Font::ui(fonts.ui_small),
        (name_x, y + 11.0),
        "名称（如：小秘书）",
        p.text_muted,
        card,
    );
    let name_r = Rect::new(name_x, y + 18.0, name_w, 30.0);
    let name_focused = state.focus == FocusTarget::BotName;
    let caret = draw_text_field_single(
        frame,
        p,
        fonts,
        name_r,
        modal.name,
        "输入 Bot 名称…",
        name_focused,
        if name_focused {
            state.ime_preedit
        } else {
            None
        },
        card,
    );
    if name_focused {
        out.ime_cursor = caret;
    }
    out.hits.push(HitRegion {
        rect: name_r,
        target: HitTarget::FocusBotName,
    });
    y += 58.0;

    // 头像选择（首字 + 10 个内置单色矢量预设）
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        "头像",
        p.text_muted,
        card,
    );
    y += 18.0;
    let av_count = 1 + crate::avatars::BOT_AVATARS.len();
    let av_gap = 5.0;
    let av_w = (iw - av_gap * (av_count - 1) as f32) / av_count as f32;
    let av_h = 28.0;
    for i in 0..av_count {
        let r = Rect::new(card.x + pad + i as f32 * (av_w + av_gap), y, av_w, av_h);
        let target_key: Option<&'static str> = if i == 0 {
            None
        } else {
            Some(crate::avatars::BOT_AVATARS[i - 1].key)
        };
        let active = modal.avatar == target_key;
        let hovered = r.contains(state.hover.0, state.hover.1);
        let bg = if active {
            p.selected_inactive
        } else if hovered {
            p.hover
        } else {
            p.group_bg
        };
        let edge = if active {
            p.accent.alpha(0.85)
        } else {
            p.border.alpha(0.45)
        };
        draw_surface(frame, r, bg, edge, RADIUS_ROW, card);
        let fg = if active { p.text } else { p.text_muted };
        if let Some(key) = target_key {
            let preset = &crate::avatars::BOT_AVATARS[i - 1];
            draw_mono_svg_icon(
                frame,
                key,
                preset.svg,
                (r.x + r.w * 0.5, r.y + r.h * 0.5),
                16.0,
                fg,
                r,
            );
        } else {
            let glyph = monogram(preview_name);
            let gw = frame.measure(Font::ui(fonts.ui).bold(), &glyph);
            frame.text(
                Font::ui(fonts.ui).bold(),
                (r.x + (r.w - gw) * 0.5, fonts.ui_baseline(r, fonts.ui)),
                &glyph,
                fg,
                r,
            );
        }
        out.hits.push(HitRegion {
            rect: r,
            target: HitTarget::PickBotAvatar(target_key.map(str::to_owned)),
        });
    }
    y += 38.0;

    // 背景色选择（复用主题 10 色徽章调色板）
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        "背景色",
        p.text_muted,
        card,
    );
    y += 18.0;
    let sw_size = 24.0;
    let sw_gap = ((iw - sw_size * p.badges.len() as f32)
        / (p.badges.len().saturating_sub(1) as f32))
        .clamp(4.0, 14.0);
    for (i, &(sbg, sfg)) in p.badges.iter().enumerate() {
        let r = Rect::new(
            card.x + pad + i as f32 * (sw_size + sw_gap),
            y,
            sw_size,
            sw_size,
        );
        let active = active_color_slot == i;
        let hovered = r.contains(state.hover.0, state.hover.1);
        if active || hovered {
            let ring_col = if active { p.text } else { p.border };
            frame.rect_clipped(r, sw_size * 0.5, ring_col, card);
            let inner = r.inset(2.0, 2.0);
            frame.rect_clipped(inner, inner.h * 0.5, sbg, card);
        } else {
            frame.rect_clipped(r, sw_size * 0.5, sbg, card);
        }
        if active {
            let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
            let mark = [
                Stroke::Line(cx - 4.0, cy + 0.3, cx - 1.2, cy + 3.2),
                Stroke::Line(cx - 1.2, cy + 3.2, cx + 4.3, cy - 2.8),
            ];
            frame.stroke(&mark, 1.8, sfg, r);
        }
        out.hits.push(HitRegion {
            rect: r,
            target: HitTarget::PickBotColor(Some(i as u8)),
        });
    }
    y += 34.0;

    // 默认客户端选择
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        "默认客户端",
        p.text_muted,
        card,
    );
    y += 18.0;
    let clients = state.client_order;
    let gap = 6.0;
    let pill_w = (iw - gap * 3.0) / 4.0;
    for (i, backend) in clients.into_iter().enumerate() {
        let r = Rect::new(card.x + pad + i as f32 * (pill_w + gap), y, pill_w, 28.0);
        let active = modal.backend == backend;
        let hovered = r.contains(state.hover.0, state.hover.1);
        let bg = if active {
            p.selected_inactive
        } else if hovered {
            p.hover
        } else {
            p.group_bg
        };
        let edge = if active {
            p.accent.alpha(0.75)
        } else {
            p.border.alpha(0.45)
        };
        draw_surface(frame, r, bg, edge, RADIUS_ROW, card);
        draw_client_icon(
            frame,
            backend.key(),
            (r.x + 14.0, r.y + r.h * 0.5),
            12.0,
            if active { p.text } else { p.text_muted },
            r,
        );
        let short_name = if backend == Backend::Antigravity {
            "Agy"
        } else {
            backend.name()
        };
        let lbl = ellipsize(frame, short_name, fonts.ui_small, (r.w - 28.0).max(16.0));
        frame.text(
            Font::ui(fonts.ui_small),
            (r.x + 24.0, fonts.ui_baseline(r, fonts.ui_small)),
            &lbl,
            if active { p.text } else { p.text_muted },
            r,
        );
        out.hits.push(HitRegion {
            rect: r,
            target: HitTarget::PickBotBackend(backend),
        });
    }
    y += 38.0;

    // 系统提示词（3 行多行输入）
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        "职责 / 系统提示词（可选）",
        p.text_muted,
        card,
    );
    y += BOT_MODAL_PROMPT_LABEL_STEP;
    let prompt_r = Rect::new(card.x + pad, y, iw, prompt_h);
    let prompt_focused = state.focus == FocusTarget::BotPrompt;
    let p_caret = draw_text_field_boxed_multiline(
        frame,
        p,
        fonts,
        prompt_r,
        modal.prompt,
        "例如：帮我整理待办、总结会话进度…（Enter 换行，Ctrl+Enter 保存）",
        prompt_focused,
        if prompt_focused {
            state.ime_preedit
        } else {
            None
        },
        card,
    );
    if prompt_focused {
        out.ime_cursor = p_caret;
    }
    out.hits.push(HitRegion {
        rect: prompt_r,
        target: HitTarget::FocusBotPrompt,
    });
    y += prompt_h + BOT_MODAL_PROMPT_GAP;

    let dir_label = modal.workspace_dir.map_or_else(
        || "绑定代码库（默认使用 Bot Home）".to_owned(),
        |path| format!("代码库：{}", path.display()),
    );
    let mut dir_r = Rect::new(card.x + pad, y, iw, 26.0);
    if modal.workspace_dir.is_some() {
        let clear = Rect::new(dir_r.right() - 60.0, y, 60.0, dir_r.h);
        dir_r.w -= 66.0;
        draw_pill_button(frame, p, fonts, clear, "解绑", false, state.hover, card);
        push_hit(out, clear, card, HitTarget::ClearBotFolder);
    }
    draw_surface(
        frame,
        dir_r,
        if dir_r.contains(state.hover.0, state.hover.1) {
            p.hover
        } else {
            p.group_bg
        },
        p.border.alpha(0.35),
        RADIUS_ROW,
        card,
    );
    let dir_txt = ellipsize(
        frame,
        &dir_label,
        fonts.ui_small,
        (dir_r.w - 16.0).max(20.0),
    );
    frame.text(
        Font::ui(fonts.ui_small),
        (dir_r.x + 8.0, fonts.ui_baseline(dir_r, fonts.ui_small)),
        &dir_txt,
        p.text_muted,
        dir_r,
    );
    out.hits.push(HitRegion {
        rect: dir_r,
        target: HitTarget::PickBotFolder,
    });
    y += 34.0;

    // Bot 独立记忆开关（MEMORY.md / memory/*.md）
    let mem_r = Rect::new(card.x + pad, y, iw, 26.0);
    let mem_hovered = mem_r.contains(state.hover.0, state.hover.1);
    draw_surface(
        frame,
        mem_r,
        if mem_hovered { p.hover } else { p.group_bg },
        if modal.memory_enabled {
            p.accent.alpha(0.55)
        } else {
            p.border.alpha(0.35)
        },
        RADIUS_ROW,
        card,
    );
    let box_r = Rect::new(mem_r.x + 8.0, mem_r.y + 6.0, 14.0, 14.0);
    draw_surface(
        frame,
        box_r,
        if modal.memory_enabled {
            p.accent
        } else {
            p.editor_bg
        },
        if modal.memory_enabled {
            p.accent
        } else {
            p.border
        },
        3.0,
        mem_r,
    );
    if modal.memory_enabled {
        let (bx, by) = (box_r.x, box_r.y);
        let mark = [
            cpui_render::Stroke::Line(bx + 3.2, by + 7.2, bx + 5.9, by + 10.0),
            cpui_render::Stroke::Line(bx + 5.9, by + 10.0, bx + 10.8, by + 4.3),
        ];
        frame.stroke(&mark, 1.5, p.editor_bg, mem_r);
    }
    frame.text(
        Font::ui(fonts.ui_small),
        (
            box_r.right() + 8.0,
            fonts.ui_baseline(mem_r, fonts.ui_small),
        ),
        "启用 Bot 独立记忆（MEMORY.md）",
        if modal.memory_enabled {
            p.text
        } else {
            p.text_muted
        },
        mem_r,
    );
    out.hits.push(HitRegion {
        rect: mem_r,
        target: HitTarget::ToggleBotMemory,
    });
    y += 36.0;

    // 底部按钮
    let btn_w = 78.0;
    let ok_r = Rect::new(card.right() - pad - btn_w, y, btn_w, 28.0);
    let cancel_r = Rect::new(ok_r.x - 8.0 - btn_w, y, btn_w, 28.0);
    draw_pill_button(frame, p, fonts, cancel_r, "取消", false, state.hover, card);
    draw_pill_button(
        frame,
        p,
        fonts,
        ok_r,
        if modal.editing { "保存" } else { "创建" },
        true,
        state.hover,
        card,
    );
    out.hits.push(HitRegion {
        rect: cancel_r,
        target: HitTarget::CloseBotModal,
    });
    out.hits.push(HitRegion {
        rect: ok_r,
        target: HitTarget::ConfirmCreateBot,
    });
}

// Drawing helpers receive explicit geometry and interaction state.
#[allow(clippy::too_many_arguments)]
fn draw_bot_panel_pill(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    clip: Rect,
    label: &str,
    active: bool,
    accent: bool,
    hover: (f32, f32),
) -> bool {
    let hovered = rect.contains(hover.0, hover.1) && clip.contains(hover.0, hover.1);
    let bg = if active {
        p.accent_fill
    } else if hovered {
        p.hover
    } else {
        p.group_bg
    };
    let fg = if active {
        p.text_on_accent
    } else if accent {
        p.accent
    } else if hovered {
        p.text
    } else {
        p.text_muted
    };
    frame.rect_clipped(rect, RADIUS_ROW - 1.0, bg, clip);
    let font = Font::ui(fonts.ui_small);
    let tw = frame.measure(font, label);
    let tx = (rect.x + (rect.w - tw) * 0.5).max(rect.x + 4.0);
    frame.text(
        font,
        (tx, fonts.ui_baseline(rect, fonts.ui_small)),
        label,
        fg,
        clip,
    );
    hovered
}

fn draw_bot_tab_icon(
    frame: &mut Frame<'_>,
    tab: BotPanelTab,
    center: (f32, f32),
    color: Color,
    clip: Rect,
) {
    let (id, paths) = match tab {
        BotPanelTab::Overview => (
            "bot-tab-overview",
            r#"<rect x="3" y="3" width="6" height="6" rx="1"/><rect x="15" y="3" width="6" height="6" rx="1"/><rect x="3" y="15" width="6" height="6" rx="1"/><rect x="15" y="15" width="6" height="6" rx="1"/>"#,
        ),
        BotPanelTab::Items => (
            "bot-tab-items",
            r#"<path d="m3 6 2 2 4-4M13 6h8M3 13l2 2 4-4M13 13h8M3 20l2 2 4-4M13 20h8"/>"#,
        ),
        BotPanelTab::Chats => (
            "bot-tab-chats",
            r#"<path d="M13 12H7l-4 4V3h13v6M11 16v3h6l4 3V10h-2"/>"#,
        ),
        BotPanelTab::Files => ("bot-tab-files", r#"<path d="M3 8V4h7l3 3h8v13H3V8h18"/>"#),
        BotPanelTab::Schedules => (
            "bot-tab-schedules",
            r#"<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 2v6M16 2v6M7 14h2M12 14h2M17 14h1M7 18h2M12 18h2"/>"#,
        ),
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>"#
    );
    draw_mono_svg_icon(frame, id, &svg, center, 16.0, color, clip);
}

fn draw_bot_panel_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    area: Rect,
    out: &mut DrawOutput,
) {
    // Host owns TOP_BAR and all primary tool navigation.
    let inner = Rect::new(
        area.x + 4.0,
        area.y + 2.0 + PANE_HEADER_HEIGHT,
        (area.w - 6.0).max(0.0),
        (area.h - 4.0 - PANE_HEADER_HEIGHT).max(0.0),
    );
    let hdr = Rect::new(inner.x, inner.y, inner.w, 0.0);
    let secondary = Rect::new(inner.x, hdr.bottom(), inner.w, 42.0);
    let font_small = Font::ui(fonts.ui_small);
    let tabs = [
        (BotPanelTab::Overview, "\u{6982}\u{89c8}"),
        (BotPanelTab::Items, "\u{4efb}\u{52a1}"),
        (BotPanelTab::Chats, "\u{4f1a}\u{8bdd}"),
        (BotPanelTab::Files, "\u{6587}\u{4ef6}"),
        (BotPanelTab::Schedules, "\u{8ba1}\u{5212}"),
    ];
    let width = ((secondary.w - 16.0) / 5.0).max(0.0);
    let open_items = state.bot_panel.items.received.len() + state.bot_panel.items.outgoing.len();
    let chat_activity = state.bot_panel.sessions.iter().any(|s| s.running)
        || state
            .bot_panel
            .active_bot_id
            .is_some_and(|id| state.unread_bots.contains(id));
    frame.rect_clipped(
        Rect::new(
            secondary.x + 8.0,
            secondary.bottom() - 1.0,
            (secondary.w - 16.0).max(0.0),
            1.0,
        ),
        0.0,
        p.border.alpha(0.55),
        secondary,
    );
    for (i, (tab, label)) in tabs.into_iter().enumerate() {
        let rect = Rect::new(
            secondary.x + 8.0 + i as f32 * width,
            secondary.y,
            width,
            secondary.h,
        );
        let clip = rect.intersect(secondary);
        let selected = state.bot_panel.tab == tab;
        if rect.contains(state.hover.0, state.hover.1) {
            frame.rect_clipped(
                Rect::new(
                    rect.x + 2.0,
                    rect.y + 3.0,
                    (rect.w - 4.0).max(0.0),
                    rect.h - 7.0,
                ),
                4.0,
                p.hover,
                clip,
            );
        }
        let label_w = frame.measure(font_small, label);
        let show_icon = width >= label_w + 28.0;
        let count =
            (tab == BotPanelTab::Items && open_items > 0 && width >= label_w + 56.0).then(|| {
                if open_items > 99 {
                    "99+".to_owned()
                } else {
                    open_items.to_string()
                }
            });
        let badge_w = count.as_ref().map_or(0.0, |text| {
            (frame.measure(font_small, text) + 10.0).max(18.0)
        });
        let dot = tab == BotPanelTab::Chats && chat_activity && width >= label_w + 44.0;
        let content_w = label_w
            + if show_icon { 22.0 } else { 0.0 }
            + if count.is_some() {
                badge_w + 6.0
            } else if dot {
                12.0
            } else {
                0.0
            };
        let x = rect.x + ((rect.w - content_w) * 0.5).max(2.0);
        if show_icon {
            draw_bot_tab_icon(
                frame,
                tab,
                (x + 8.0, rect.y + 20.0),
                if selected { p.accent } else { p.text_muted },
                clip,
            );
        }
        let tx = x + if show_icon { 22.0 } else { 0.0 };
        frame.text(
            font_small,
            (tx, fonts.ui_baseline(rect, fonts.ui_small)),
            label,
            if selected { p.text } else { p.text_muted },
            clip,
        );
        if let Some(count) = count {
            let badge = Rect::new(tx + label_w + 6.0, rect.y + 11.0, badge_w, 18.0);
            frame.rect_clipped(badge, 9.0, p.selected_inactive, clip);
            let tw = frame.measure(font_small, &count);
            frame.text(
                font_small,
                (
                    badge.x + (badge.w - tw) * 0.5,
                    fonts.ui_baseline(badge, fonts.ui_small),
                ),
                &count,
                p.text_muted,
                clip,
            );
        } else if dot {
            frame.rect_clipped(
                Rect::new(tx + label_w + 6.0, rect.y + 17.0, 6.0, 6.0),
                3.0,
                p.git_added,
                clip,
            );
        }
        if selected {
            frame.rect_clipped(
                Rect::new(x - 2.0, secondary.bottom() - 2.0, content_w + 4.0, 2.0),
                0.0,
                p.accent,
                clip,
            );
        }
        push_hit(out, rect, secondary, HitTarget::SelectBotPanelTab(tab));
    }

    // 当前 Bot 身份栏（绑定单个 Bot 实例，不展示多 Bot 切换条）
    let mut content_top = secondary.bottom() + 6.0;
    let bar = Rect::new(inner.x + 10.0, content_top, (inner.w - 20.0).max(0.0), 24.0);
    if let Some(active_id) = state.bot_panel.active_bot_id {
        let active_bot = state.bots.iter().find(|b| b.id == active_id);
        let name = state
            .bot_panel
            .active_bot_name
            .or_else(|| active_bot.map(|b| b.name.as_str()))
            .unwrap_or(active_id);
        let avatar_size = 18.0;
        let avatar_rect = Rect::new(
            bar.x,
            bar.y + (bar.h - avatar_size) * 0.5,
            avatar_size,
            avatar_size,
        );
        draw_bot_avatar(
            frame,
            p,
            fonts,
            name,
            active_bot.and_then(|b| b.avatar.as_deref()),
            active_bot.and_then(|b| b.color),
            avatar_rect,
            avatar_size * 0.5,
            (fonts.ui_small - 1.0).max(9.0),
            bar,
        );

        let open_count = state.bot_panel.items.received.len();
        let badge_text = if open_count > 0 {
            format!("{open_count} 待处理")
        } else {
            String::new()
        };
        let badge_w = if badge_text.is_empty() {
            0.0
        } else {
            frame.measure(font_small, &badge_text) + 12.0
        };
        let name_x = avatar_rect.right() + 6.0;
        let name_budget =
            (bar.right() - name_x - if badge_w > 0.0 { badge_w + 6.0 } else { 0.0 }).max(24.0);
        let label = ellipsize(frame, name, fonts.ui_small, name_budget);
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (name_x, fonts.ui_baseline(bar, fonts.ui_small)),
            &label,
            p.text,
            bar,
        );
        if badge_w > 0.0 {
            let badge_h = 18.0;
            let badge_rect = Rect::new(
                bar.right() - badge_w,
                bar.y + (bar.h - badge_h) * 0.5,
                badge_w,
                badge_h,
            );
            frame.rect_clipped(badge_rect, badge_h * 0.5, p.accent.alpha(0.14), bar);
            let tw = frame.measure(font_small, &badge_text);
            frame.text(
                font_small,
                (
                    badge_rect.x + (badge_rect.w - tw) * 0.5,
                    fonts.ui_baseline(badge_rect, fonts.ui_small),
                ),
                &badge_text,
                p.accent,
                badge_rect.intersect(bar),
            );
        }
    } else {
        frame.text(
            font_small,
            (bar.x + 2.0, fonts.ui_baseline(bar, fonts.ui_small)),
            "未选中 Bot",
            p.text_dim,
            bar,
        );
    }
    content_top = bar.bottom() + 6.0;
    frame.rect(
        Rect::new(
            inner.x + 10.0,
            content_top - 3.0,
            (inner.w - 20.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.18),
    );

    let body = Rect::new(
        inner.x + 8.0,
        content_top,
        (inner.w - 16.0).max(0.0),
        (inner.bottom() - content_top - 8.0).max(0.0),
    );
    if body.w <= 8.0 || body.h <= 8.0 {
        out.bot_panel_max_scroll = 0.0;
        return;
    }

    if state.bot_panel.active_bot_id.is_none() {
        let msg = "请先在左侧选择一个 Bot";
        let mw = frame.measure(font_small, msg);
        let text_rect = Rect::new(body.x, body.y + (body.h - 24.0) * 0.5, body.w, 24.0);
        frame.text(
            font_small,
            (
                text_rect.x + ((text_rect.w - mw) * 0.5).max(0.0),
                fonts.ui_baseline(text_rect, fonts.ui_small),
            ),
            msg,
            p.text_dim,
            body,
        );
        out.bot_panel_max_scroll = 0.0;
        return;
    }

    let content_h = match state.bot_panel.tab {
        BotPanelTab::Overview => draw_bot_panel_overview(frame, p, fonts, state, body, out),
        BotPanelTab::Items => draw_bot_panel_items_tab(frame, p, fonts, state, body, out),
        BotPanelTab::Chats => draw_bot_panel_chats_tab(frame, p, fonts, state, body, out),
        BotPanelTab::Files => draw_bot_panel_files_tab(frame, p, fonts, state, body, out),
        BotPanelTab::Schedules => draw_bot_panel_schedules_tab(frame, p, fonts, state, body, out),
    };
    out.bot_panel_max_scroll = (content_h - body.h).max(0.0);
}

fn draw_bot_panel_schedules_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let font = Font::ui(fonts.ui_small);
    let mut y = body.y - state.bot_panel.scroll;
    let start = y;
    let header = Rect::new(body.x, y, body.w, 28.0);
    frame.text(
        font,
        (header.x + 6.0, fonts.ui_baseline(header, fonts.ui_small)),
        &format!("共 {} 条计划", state.bot_panel.schedules.len()),
        p.text_dim,
        body,
    );
    let refresh = Rect::new(header.right() - 46.0, y, 44.0, BUTTON_SMALL);
    draw_bot_panel_pill(
        frame,
        p,
        fonts,
        refresh,
        body,
        "刷新",
        false,
        false,
        state.hover,
    );
    let hit = refresh.intersect(body);
    if hit.h > 0.0 {
        push_top_hit(out, hit, HitTarget::RefreshSchedules);
    }
    y += 34.0;
    if state.bot_panel.schedules.is_empty() {
        let row = Rect::new(body.x, y, body.w, 32.0);
        frame.text(
            font,
            (row.x + 6.0, fonts.ui_baseline(row, fonts.ui_small)),
            "暂无定时计划（可写入 schedules.json）",
            p.text_dim,
            body,
        );
        return y + 32.0 - start;
    }
    let bot_id = state.bot_panel.active_bot_id.unwrap_or_default();
    let now = crate::now_secs();
    for sched in state.bot_panel.schedules {
        if state.bot_panel.focus == Some(sched.id.as_str()) {
            out.bot_panel_scroll_to = Some(y - start);
        }
        let history = state
            .snapshot
            .schedule_history
            .iter()
            .filter(|run| run.bot_id == bot_id && run.schedule_id == sched.id)
            .enumerate()
            .max_by_key(|(idx, run)| (run.started_at, *idx))
            .map(|(_, run)| run);
        let extra_height = if history.is_some() { 24.0 } else { 0.0 };
        let card = Rect::new(body.x, y, body.w, 146.0 + extra_height);
        frame.rect_clipped(card, RADIUS_ROW, p.group_bg, body);
        let toggle = Rect::new(card.right() - 54.0, y + 6.0, 48.0, BUTTON_SMALL);
        let title = Rect::new(card.x + 8.0, y + 6.0, (card.w - 70.0).max(0.0), 24.0);
        frame.text(
            font.bold(),
            (title.x, fonts.ui_baseline(title, fonts.ui_small)),
            &sched.title,
            p.text,
            title.intersect(body),
        );
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            toggle,
            body,
            if sched.enabled { "启用" } else { "暂停" },
            sched.enabled,
            false,
            state.hover,
        );
        let hit = toggle.intersect(body);
        if hit.h > 0.0 {
            push_top_hit(
                out,
                hit,
                HitTarget::ToggleScheduleEnabled {
                    bot_id: bot_id.into(),
                    schedule_id: sched.id.clone(),
                },
            );
        }
        let run = state
            .bot_panel
            .schedule_runs
            .get(&schedule_run_key(bot_id, &sched.id));
        let next = if sched.enabled {
            format!(
                "下次 {}",
                format_schedule_next_hint(run.and_then(|r| r.next_run_at), now)
            )
        } else {
            "已暂停".into()
        };
        let last = run
            .filter(|r| r.last_status.is_some() || r.last_run_at.is_some())
            .map(|r| {
                format!(
                    "上次 {} · {}",
                    r.last_run_at.map_or_else(|| "—".into(), |t| t.to_string()),
                    crate::schedules::status_label(r.last_status.as_deref().unwrap_or("—"))
                )
            })
            .unwrap_or_else(|| "尚未执行".into());
        let mut rows = vec![format_schedule_cadence(&sched.expr), next, last];
        if let Some(run) = history {
            let trigger = match run.trigger {
                ScheduleTriggerKind::Scheduled => "定时",
                ScheduleTriggerKind::Manual => "手动",
            };
            rows.push(format!(
                "{} · {}{}",
                trigger,
                crate::schedules::status_label(run.status.as_key()),
                run.summary
                    .as_deref()
                    .map(|s| format!(" · {}", crate::schedules::short_summary(s)))
                    .unwrap_or_default()
            ));
        }
        for (index, text) in rows.iter().enumerate() {
            let row = Rect::new(
                card.x + 8.0,
                y + 34.0 + index as f32 * 24.0,
                (card.w - 16.0).max(0.0),
                24.0,
            );
            frame.text(
                font,
                (row.x, fonts.ui_baseline(row, fonts.ui_small)),
                text,
                p.text_dim,
                row.intersect(body),
            );
        }
        for (index, label) in ["运行", "删除"].iter().enumerate() {
            let rect = Rect::new(
                card.x + 8.0 + index as f32 * 54.0,
                y + 114.0 + extra_height,
                48.0,
                BUTTON_SMALL,
            );
            draw_bot_panel_pill(
                frame,
                p,
                fonts,
                rect,
                body,
                label,
                false,
                false,
                state.hover,
            );
            let target = if index == 0 {
                HitTarget::RunScheduleNow {
                    bot_id: bot_id.into(),
                    schedule_id: sched.id.clone(),
                }
            } else {
                HitTarget::DeleteSchedule {
                    bot_id: bot_id.into(),
                    schedule_id: sched.id.clone(),
                }
            };
            let hit = rect.intersect(body);
            if hit.h > 0.0 {
                push_top_hit(out, hit, target);
            }
        }
        y += card.h + 8.0;
    }
    y - start
}

fn draw_bot_panel_section_header(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    body: Rect,
    y: f32,
    title: &str,
    count: usize,
) -> f32 {
    let row = Rect::new(body.x, y, body.w, 20.0);
    let label = format!("{title} ({count})");
    frame.text(
        Font::ui(fonts.ui_small).bold(),
        (row.x + 2.0, fonts.ui_baseline(row, fonts.ui_small)),
        &label,
        p.text_dim,
        body,
    );
    row.bottom() + 4.0
}

fn verdict_label(verdict: BotItemVerdict) -> &'static str {
    match verdict {
        BotItemVerdict::Pass => "通过",
        BotItemVerdict::ChangesRequested => "需修改",
        BotItemVerdict::Reject => "驳回",
    }
}

fn draw_bot_panel_items_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let mut y = body.y - state.bot_panel.scroll;
    let start_y = y;

    // 1. 待处理（received）
    y = draw_bot_panel_section_header(
        frame,
        p,
        fonts,
        body,
        y,
        "待处理",
        state.bot_panel.items.received.len(),
    );
    if state.bot_panel.items.received.is_empty() {
        let empty = Rect::new(body.x, y, body.w, 34.0);
        frame.rect_clipped(empty, RADIUS_ROW, p.group_bg, body);
        frame.text(
            Font::ui(fonts.ui_small),
            (empty.x + 10.0, fonts.ui_baseline(empty, fonts.ui_small)),
            "当前没有待处理任务单",
            p.text_dim,
            body,
        );
        y = empty.bottom() + 10.0;
    } else {
        for item in &state.bot_panel.items.received {
            if state.bot_panel.focus == Some(item.id.as_str()) {
                out.bot_panel_scroll_to = Some(y - start_y);
            }
            y = draw_bot_item_card(frame, p, fonts, state, body, y, item, out);
        }
        y += 6.0;
    }

    // 2. 已发出（outgoing，非空才显示）
    if !state.bot_panel.items.outgoing.is_empty() {
        y = draw_bot_panel_section_header(
            frame,
            p,
            fonts,
            body,
            y,
            "已发出",
            state.bot_panel.items.outgoing.len(),
        );
        for item in &state.bot_panel.items.outgoing {
            if state.bot_panel.focus == Some(item.id.as_str()) {
                out.bot_panel_scroll_to = Some(y - start_y);
            }
            y = draw_bot_item_card(frame, p, fonts, state, body, y, item, out);
        }
        y += 6.0;
    }

    // 3. 已完成（done，默认折叠）
    if !state.bot_panel.items.done.is_empty() {
        let hdr_row = Rect::new(body.x, y, body.w, 22.0);
        let done_label = format!("已完成 ({})", state.bot_panel.items.done.len());
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (hdr_row.x + 2.0, fonts.ui_baseline(hdr_row, fonts.ui_small)),
            &done_label,
            p.text_dim,
            body,
        );
        let toggle_label = if state.bot_panel.show_done {
            "收起"
        } else {
            "展开"
        };
        let tw = frame.measure(Font::ui(fonts.ui_small), toggle_label) + 12.0;
        let toggle_rect = Rect::new(hdr_row.right() - tw, hdr_row.y + 1.0, tw, 18.0);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            toggle_rect,
            body,
            toggle_label,
            false,
            false,
            state.hover,
        );
        push_hit(out, toggle_rect, body, HitTarget::ToggleBotItemSectionDone);
        y = hdr_row.bottom() + 4.0;

        if state.bot_panel.show_done {
            for item in &state.bot_panel.items.done {
                if state.bot_panel.focus == Some(item.id.as_str()) {
                    out.bot_panel_scroll_to = Some(y - start_y);
                }
                y = draw_bot_item_card(frame, p, fonts, state, body, y, item, out);
            }
        }
    }

    (y - start_y).max(0.0)
}

// Drawing helpers receive explicit geometry and interaction state.
#[allow(clippy::too_many_arguments)]
fn draw_bot_item_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    y: f32,
    item: &BotItemRecord,
    out: &mut DrawOutput,
) -> f32 {
    let is_open = item.status == BotItemStatus::Open;
    let pad = 8.0;
    let inner_w = (body.w - pad * 2.0).max(40.0);
    let font_small = Font::ui(fonts.ui_small);
    let font_ui = Font::ui(fonts.ui);

    let note_lines: Vec<String> = if item.note.trim().is_empty() {
        Vec::new()
    } else {
        let mut lines = wrap_lines(frame, item.note.trim(), fonts.ui_small, inner_w);
        lines.truncate(2);
        lines
    };

    let inline_complete = matches!(
        state.bot_panel.inline_action,
        Some(crate::BotItemInlineAction::Complete(id)) if id == &item.id
    );
    let inline_reassign = matches!(
        state.bot_panel.inline_action,
        Some(crate::BotItemInlineAction::Reassign(id)) if id == &item.id
    );
    let has_verdict_row = item.verdict.is_some();

    let mut card_h = pad + 18.0 + 16.0; // title + meta
    if has_verdict_row {
        card_h += 18.0;
    }
    if !note_lines.is_empty() {
        card_h += note_lines.len() as f32 * 15.0 + 2.0;
    }
    if is_open {
        card_h += 26.0;
        if inline_complete || inline_reassign {
            card_h += 26.0;
        }
    }
    card_h += pad;

    let card = Rect::new(body.x, y, body.w, card_h);
    let next_y = card.bottom() + 6.0;
    if card.bottom() < body.y - 20.0 || card.y > body.bottom() + 20.0 {
        return next_y;
    }

    draw_surface(
        frame,
        card,
        p.group_bg,
        p.border.alpha(0.28),
        RADIUS_ROW,
        body,
    );

    let mut cy = card.y + pad;

    // 标题行：[审查]/[任务] + 标题（有 worktree 时可点击跳转）
    let kind_label = match item.kind {
        BotItemKind::Review => "[审查]",
        BotItemKind::Task => "[任务]",
        BotItemKind::Merge => "[合入]",
        BotItemKind::Plan => "[方案]",
    };
    let kind_w = frame.measure(font_small, kind_label) + 4.0;
    let kind_rect = Rect::new(card.x + pad, cy, kind_w, 16.0);
    frame.text(
        font_small.bold(),
        (kind_rect.x, fonts.ui_baseline(kind_rect, fonts.ui_small)),
        kind_label,
        if item.kind == BotItemKind::Review {
            p.accent
        } else {
            p.text_muted
        },
        body,
    );
    let title_x = kind_rect.right() + 4.0;
    let title_max_w = (card.right() - pad - title_x).max(20.0);
    let title_txt = ellipsize(frame, &item.title, fonts.ui, title_max_w);
    let title_rect = Rect::new(title_x, cy - 1.0, title_max_w, 18.0);
    let title_hovered = item.worktree.is_some()
        && title_rect.contains(state.hover.0, state.hover.1)
        && body.contains(state.hover.0, state.hover.1);
    frame.text(
        font_ui.bold(),
        (title_rect.x, fonts.ui_baseline(title_rect, fonts.ui)),
        &title_txt,
        if title_hovered { p.accent } else { p.text },
        body,
    );
    if let Some(wt) = item.worktree.as_ref() {
        push_hit(
            out,
            title_rect,
            body,
            HitTarget::JumpBotItemWorktree(wt.clone()),
        );
    }
    cy += 18.0;

    // 元信息行：from → to · v{version} · 可选 worktree 短名
    let wt_suffix = item
        .worktree
        .as_ref()
        .and_then(|wt| wt.file_name())
        .map(|n| format!(" · {}", n.to_string_lossy()))
        .unwrap_or_default();
    let meta = format!(
        "{} → {} · v{}{}",
        item.from_bot, item.to_bot, item.version, wt_suffix
    );
    let meta_txt = ellipsize(frame, &meta, fonts.ui_small, inner_w);
    let meta_rect = Rect::new(card.x + pad, cy, inner_w, 15.0);
    frame.text(
        font_small,
        (meta_rect.x, fonts.ui_baseline(meta_rect, fonts.ui_small)),
        &meta_txt,
        p.text_dim,
        body,
    );
    cy += 16.0;

    // 可选 verdict 徽章
    if let Some(verdict) = item.verdict {
        let vl = verdict_label(verdict);
        let vw = frame.measure(font_small, vl) + 12.0;
        let vr = Rect::new(card.x + pad, cy, vw, 16.0);
        let vcol = match verdict {
            BotItemVerdict::Pass => p.accent,
            BotItemVerdict::ChangesRequested => p.text,
            BotItemVerdict::Reject => p.error,
        };
        frame.rect_clipped(vr, RADIUS_ROW - 1.0, vcol.alpha(0.16), body);
        frame.text(
            font_small,
            (vr.x + 6.0, fonts.ui_baseline(vr, fonts.ui_small)),
            vl,
            vcol,
            body,
        );
        cy += 18.0;
    }

    // 可选 note 摘要
    if !note_lines.is_empty() {
        for line in &note_lines {
            let lr = Rect::new(card.x + pad, cy, inner_w, 15.0);
            frame.text(
                font_small,
                (lr.x, fonts.ui_baseline(lr, fonts.ui_small)),
                line,
                p.text_muted,
                body,
            );
            cy += 15.0;
        }
        cy += 2.0;
    }

    // Open 操作按钮行
    if is_open {
        cy += 4.0;
        let btn_h = 20.0;
        let managed = matches!(item.kind, BotItemKind::Merge | BotItemKind::Plan);
        let done_label = if managed {
            "打开交付总览"
        } else {
            "完成"
        };
        let done_w = frame.measure(font_small, done_label) + 14.0;
        let done_btn = Rect::new(card.x + pad, cy, done_w, btn_h);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            done_btn,
            body,
            done_label,
            inline_complete,
            false,
            state.hover,
        );
        push_hit(
            out,
            done_btn,
            body,
            if managed {
                HitTarget::SelectView(MainView::Delivery)
            } else {
                HitTarget::ToggleBotItemActionComplete(item.id.clone())
            },
        );

        if managed {
            return next_y;
        }
        let reassign_label = "转交";
        let reassign_w = frame.measure(font_small, reassign_label) + 14.0;
        let reassign_btn = Rect::new(done_btn.right() + 6.0, cy, reassign_w, btn_h);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            reassign_btn,
            body,
            reassign_label,
            inline_reassign,
            false,
            state.hover,
        );
        push_hit(
            out,
            reassign_btn,
            body,
            HitTarget::ToggleBotItemActionReassign(item.id.clone()),
        );

        if let Some(wt) = item.worktree.as_ref() {
            let jump_label = "跳转工作树";
            let jw = frame.measure(font_small, jump_label) + 12.0;
            if reassign_btn.right() + 6.0 + jw <= card.right() - pad {
                let jump_btn = Rect::new(card.right() - pad - jw, cy, jw, btn_h);
                draw_bot_panel_pill(
                    frame,
                    p,
                    fonts,
                    jump_btn,
                    body,
                    jump_label,
                    false,
                    true,
                    state.hover,
                );
                push_hit(
                    out,
                    jump_btn,
                    body,
                    HitTarget::JumpBotItemWorktree(wt.clone()),
                );
            }
        }
        cy += btn_h + 6.0;

        if inline_complete {
            let mut px = card.x + pad;
            if item.kind == BotItemKind::Review {
                for (label, verdict) in [
                    ("通过", BotItemVerdict::Pass),
                    ("需修改", BotItemVerdict::ChangesRequested),
                    ("驳回", BotItemVerdict::Reject),
                ] {
                    let pw = frame.measure(font_small, label) + 12.0;
                    let pr = Rect::new(px, cy, pw, btn_h);
                    draw_bot_panel_pill(
                        frame,
                        p,
                        fonts,
                        pr,
                        body,
                        label,
                        false,
                        verdict == BotItemVerdict::Pass,
                        state.hover,
                    );
                    push_hit(
                        out,
                        pr,
                        body,
                        HitTarget::CompleteBotItem {
                            id: item.id.clone(),
                            verdict: Some(verdict),
                            expected_version: item.version,
                        },
                    );
                    px = pr.right() + 4.0;
                }
            } else {
                let label = "确认完成";
                let pw = frame.measure(font_small, label) + 14.0;
                let pr = Rect::new(px, cy, pw, btn_h);
                draw_bot_panel_pill(frame, p, fonts, pr, body, label, true, false, state.hover);
                push_hit(
                    out,
                    pr,
                    body,
                    HitTarget::CompleteBotItem {
                        id: item.id.clone(),
                        verdict: None,
                        expected_version: item.version,
                    },
                );
            }
        } else if inline_reassign {
            let mut px = card.x + pad;
            let mut any = false;
            for bot in state.bots {
                if bot.id == item.to_bot {
                    continue;
                }
                any = true;
                let label = ellipsize(frame, &bot.name, fonts.ui_small, 72.0);
                let pw = frame.measure(font_small, &label) + 12.0;
                if px + pw > card.right() - pad {
                    break;
                }
                let pr = Rect::new(px, cy, pw, btn_h);
                draw_bot_panel_pill(frame, p, fonts, pr, body, &label, false, true, state.hover);
                push_hit(
                    out,
                    pr,
                    body,
                    HitTarget::ReassignBotItem {
                        id: item.id.clone(),
                        to_bot: bot.id.clone(),
                        expected_version: item.version,
                    },
                );
                px = pr.right() + 4.0;
            }
            if !any {
                frame.text(
                    font_small,
                    (
                        px,
                        fonts.ui_baseline(Rect::new(px, cy, inner_w, btn_h), fonts.ui_small),
                    ),
                    "没有其他可转交的 Bot",
                    p.text_dim,
                    body,
                );
            }
        }
    }

    next_y
}

fn dispatch_status_label(status: DispatchStatus) -> &'static str {
    match status {
        DispatchStatus::Queued => "排队中",
        DispatchStatus::Running => "运行中",
        DispatchStatus::Completed => "已完成",
        DispatchStatus::Failed => "失败",
    }
}

fn draw_bot_panel_chats_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let mut y = body.y - state.bot_panel.scroll;
    let start_y = y;

    if state.bot_panel.sessions.is_empty() && state.bot_panel.dispatches.is_empty() {
        let empty = Rect::new(body.x, y, body.w, 40.0);
        frame.rect_clipped(empty, RADIUS_ROW, p.group_bg, body);
        frame.text(
            Font::ui(fonts.ui_small),
            (empty.x + 10.0, fonts.ui_baseline(empty, fonts.ui_small)),
            "当前没有关联会话或派工记录",
            p.text_dim,
            body,
        );
        return empty.bottom() - start_y;
    }

    // 1. 会话（Sessions）
    if !state.bot_panel.sessions.is_empty() {
        y = draw_bot_panel_section_header(
            frame,
            p,
            fonts,
            body,
            y,
            "会话",
            state.bot_panel.sessions.len(),
        );
        for s in &state.bot_panel.sessions {
            y = draw_bot_session_card(frame, p, fonts, state, body, y, s, out);
        }
        y += 6.0;
    }

    // 2. 派工（Dispatches）
    if !state.bot_panel.dispatches.is_empty() {
        y = draw_bot_panel_section_header(
            frame,
            p,
            fonts,
            body,
            y,
            "派工",
            state.bot_panel.dispatches.len(),
        );
        for d in &state.bot_panel.dispatches {
            y = draw_bot_dispatch_card(frame, p, fonts, state, body, y, d, out);
        }
    }

    (y - start_y).max(0.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_bot_session_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    y: f32,
    s: &ShellAgentSession,
    out: &mut DrawOutput,
) -> f32 {
    let pad = 8.0;
    let card_h = pad + 18.0 + 16.0 + pad;
    let card = Rect::new(body.x, y, body.w, card_h);
    let next_y = card.bottom() + 6.0;
    if card.bottom() < body.y - 20.0 || card.y > body.bottom() + 20.0 {
        return next_y;
    }

    let hovered =
        card.contains(state.hover.0, state.hover.1) && body.contains(state.hover.0, state.hover.1);
    let bg = if s.active {
        p.selected_inactive
    } else if hovered {
        p.hover
    } else {
        p.group_bg
    };
    draw_surface(frame, card, bg, p.border.alpha(0.28), RADIUS_ROW, body);

    let font_ui = Font::ui(fonts.ui);
    let font_small = Font::ui(fonts.ui_small);
    let cy = card.y + pad;

    // 标题行：状态圆点/spinner + 客户端图标 + 标题
    let status_cx = card.x + pad + 4.0;
    let status_cy = cy + 8.0;
    if s.waiting {
        frame.rect_clipped(
            Rect::new(status_cx - 3.0, status_cy - 3.0, 6.0, 6.0),
            3.0,
            p.warning,
            body,
        );
    } else if s.running {
        icons::spinner(
            frame,
            (status_cx, status_cy),
            4.5,
            icons::spin_turn() * 0.5,
            p.accent,
            body,
        );
        out.nav_animating = true;
    } else if s.failed {
        frame.rect_clipped(
            Rect::new(status_cx - 3.0, status_cy - 3.0, 6.0, 6.0),
            3.0,
            p.error,
            body,
        );
    } else {
        frame.rect_clipped(
            Rect::new(status_cx - 2.5, status_cy - 2.5, 5.0, 5.0),
            2.5,
            p.text_dim,
            body,
        );
    }

    draw_client_icon(
        frame,
        s.backend_key,
        (card.x + pad + 18.0, status_cy),
        12.0,
        if s.active || hovered {
            p.text
        } else {
            p.text_muted
        },
        body,
    );

    let status_hint = if s.waiting {
        "待确认"
    } else if s.running {
        "运行中"
    } else if s.failed {
        "异常"
    } else {
        ""
    };
    let hint_w = if status_hint.is_empty() {
        0.0
    } else {
        frame.measure(font_small, status_hint) + 8.0
    };
    let title_x = card.x + pad + 29.0;
    let title_max_w = (card.right() - pad - hint_w - title_x).max(20.0);
    let title_txt = ellipsize(frame, &s.title, fonts.ui, title_max_w);
    let title_rect = Rect::new(title_x, cy - 1.0, title_max_w, 18.0);
    frame.text(
        font_ui.bold(),
        (title_rect.x, fonts.ui_baseline(title_rect, fonts.ui)),
        &title_txt,
        p.text,
        body,
    );
    if !status_hint.is_empty() {
        let h_col = if s.waiting {
            p.warning
        } else if s.running {
            p.accent
        } else {
            p.error
        };
        let hr = Rect::new(card.right() - pad - hint_w + 4.0, cy, hint_w - 4.0, 16.0);
        frame.text(
            font_small,
            (hr.x, fonts.ui_baseline(hr, fonts.ui_small)),
            status_hint,
            h_col,
            body,
        );
    }

    // 元信息行：后端标签 · 工作树短名
    let wt_name = s
        .worktree
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| s.worktree.to_string_lossy().into_owned());
    let meta = format!("{} · {}", s.backend_key, wt_name);
    let inner_w = (card.w - pad * 2.0).max(20.0);
    let meta_txt = ellipsize(frame, &meta, fonts.ui_small, inner_w);
    let meta_rect = Rect::new(card.x + pad, cy + 18.0, inner_w, 15.0);
    frame.text(
        font_small,
        (meta_rect.x, fonts.ui_baseline(meta_rect, fonts.ui_small)),
        &meta_txt,
        p.text_dim,
        body,
    );

    push_hit(
        out,
        card,
        body,
        HitTarget::SelectAgentSession {
            worktree: s.worktree.clone(),
            backend_key: s.backend_key.to_owned(),
            session_id: s.id.clone(),
        },
    );
    next_y
}

#[allow(clippy::too_many_arguments)]
fn draw_bot_dispatch_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    y: f32,
    d: &DispatchRecord,
    out: &mut DrawOutput,
) -> f32 {
    let pad = 8.0;
    let inner_w = (body.w - pad * 2.0).max(40.0);
    let font_small = Font::ui(fonts.ui_small);
    let font_ui = Font::ui(fonts.ui);

    let mut detail_parts = Vec::new();
    if let Some(code) = d.error_code.as_deref().filter(|s| !s.trim().is_empty()) {
        detail_parts.push(format!("code: {}", code.trim()));
    }
    if let Some(retry) = d.retry_at.as_deref().filter(|s| !s.trim().is_empty()) {
        detail_parts.push(format!("retry: {}", retry.trim()));
    }
    if let Some(summary) = d.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        detail_parts.push(summary.trim().to_owned());
    }
    let detail_lines: Vec<String> = if detail_parts.is_empty() {
        Vec::new()
    } else {
        let joined = detail_parts.join(" · ");
        let mut lines = wrap_lines(frame, &joined, fonts.ui_small, inner_w);
        lines.truncate(2);
        lines
    };

    let show_cancel = matches!(d.status, DispatchStatus::Queued | DispatchStatus::Running);
    let show_retry = d.status == DispatchStatus::Failed;

    let mut card_h = pad + 18.0 + 16.0;
    if !detail_lines.is_empty() {
        card_h += detail_lines.len() as f32 * 15.0 + 2.0;
    }
    if show_cancel || show_retry {
        card_h += 24.0;
    }
    card_h += pad;

    let card = Rect::new(body.x, y, body.w, card_h);
    let next_y = card.bottom() + 6.0;
    if card.bottom() < body.y - 20.0 || card.y > body.bottom() + 20.0 {
        return next_y;
    }

    draw_surface(
        frame,
        card,
        p.group_bg,
        p.border.alpha(0.28),
        RADIUS_ROW,
        body,
    );

    let mut cy = card.y + pad;

    // 状态 badge（右对齐）
    let st_label = dispatch_status_label(d.status);
    let st_w = frame.measure(font_small, st_label) + 12.0;
    let st_rect = Rect::new(card.right() - pad - st_w, cy, st_w, 16.0);
    let st_col = match d.status {
        DispatchStatus::Queued => p.warning,
        DispatchStatus::Running => p.accent,
        DispatchStatus::Completed => p.git_added,
        DispatchStatus::Failed => p.error,
    };
    frame.rect_clipped(st_rect, RADIUS_ROW - 1.0, st_col.alpha(0.16), body);
    frame.text(
        font_small,
        (st_rect.x + 6.0, fonts.ui_baseline(st_rect, fonts.ui_small)),
        st_label,
        st_col,
        body,
    );

    // 标题行：dispatch id + 分支名（点击跳转工作树）
    let wt_name = d
        .worktree
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| d.worktree.to_string_lossy().into_owned());
    let title_raw = if d.branch.trim().is_empty() {
        format!("{} · {}", d.id, wt_name)
    } else {
        format!("{} · {}", d.id, d.branch)
    };
    let title_max_w = (st_rect.x - 6.0 - (card.x + pad)).max(20.0);
    let title_txt = ellipsize(frame, &title_raw, fonts.ui, title_max_w);
    let title_rect = Rect::new(card.x + pad, cy - 1.0, title_max_w, 18.0);
    let title_hovered = title_rect.contains(state.hover.0, state.hover.1)
        && body.contains(state.hover.0, state.hover.1);
    frame.text(
        font_ui.bold(),
        (title_rect.x, fonts.ui_baseline(title_rect, fonts.ui)),
        &title_txt,
        if title_hovered { p.accent } else { p.text },
        body,
    );
    push_hit(
        out,
        title_rect,
        body,
        HitTarget::JumpBotItemWorktree(d.worktree.clone()),
    );
    cy += 18.0;

    // 元信息行：后端 · 工作树 basename（可点击跳转工作树）
    let meta = format!("{} · {}", d.backend.name(), wt_name);
    let meta_txt = ellipsize(frame, &meta, fonts.ui_small, inner_w);
    let meta_rect = Rect::new(card.x + pad, cy, inner_w, 15.0);
    let meta_hovered = meta_rect.contains(state.hover.0, state.hover.1)
        && body.contains(state.hover.0, state.hover.1);
    frame.text(
        font_small,
        (meta_rect.x, fonts.ui_baseline(meta_rect, fonts.ui_small)),
        &meta_txt,
        if meta_hovered { p.accent } else { p.text_dim },
        body,
    );
    push_hit(
        out,
        meta_rect,
        body,
        HitTarget::JumpBotItemWorktree(d.worktree.clone()),
    );
    cy += 16.0;

    // 可选详情：error_code / retry_at / summary
    for line in &detail_lines {
        let lr = Rect::new(card.x + pad, cy, inner_w, 15.0);
        frame.text(
            font_small,
            (lr.x, fonts.ui_baseline(lr, fonts.ui_small)),
            line,
            if d.status == DispatchStatus::Failed {
                p.error
            } else {
                p.text_muted
            },
            body,
        );
        cy += 15.0;
    }
    if !detail_lines.is_empty() {
        cy += 2.0;
    }

    // 操作按钮行
    if show_cancel {
        let label = "取消";
        let bw = frame.measure(font_small, label) + 14.0;
        let btn = Rect::new(card.x + pad, cy + 4.0, bw, 20.0);
        draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
        push_hit(out, btn, body, HitTarget::CancelDispatch(d.id.clone()));
    } else if show_retry {
        let label = "重试";
        let bw = frame.measure(font_small, label) + 14.0;
        let btn = Rect::new(card.x + pad, cy + 4.0, bw, 20.0);
        draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, true, state.hover);
        push_hit(out, btn, body, HitTarget::RetryDispatch(d.id.clone()));
    }

    next_y
}

fn draw_bot_panel_files_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let font_small = Font::ui(fonts.ui_small);

    use crate::HomeAction::*;
    let tree = state.bot_panel.tree;
    // 预览模式
    if let Some(preview) = state.bot_panel.file_preview {
        let mut y = body.y;
        let bar = Rect::new(body.x, y, body.w, 24.0);
        let back_label = "← 返回列表";
        let bw = frame.measure(font_small, back_label) + 12.0;
        let back_btn = Rect::new(bar.x, bar.y + 1.0, bw, 20.0);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            back_btn,
            body,
            back_label,
            false,
            false,
            state.hover,
        );
        push_hit(out, back_btn, body, HitTarget::CloseBotFilePreview);

        let mut title_max = (bar.right() - back_btn.right() - 8.0).max(20.0);
        let managed = state
            .bot_panel
            .files
            .iter()
            .any(|e| e.path == preview.path && e.managed);
        let label = if managed { "系统托管" } else { "编辑" };
        let btn = Rect::new(bar.right() - 68., bar.y, 68., 22.);
        draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
        if !managed {
            push_hit(out, btn, body, HitTarget::HomeEditor(preview.path.clone()));
        }
        title_max = title_max.min(btn.x - back_btn.right() - 12.);
        let title_txt = ellipsize(frame, &preview.title, fonts.ui_small, title_max);
        frame.text(
            font_small.bold(),
            (
                back_btn.right() + 6.0,
                fonts.ui_baseline(bar, fonts.ui_small),
            ),
            &title_txt,
            p.text,
            body,
        );
        y = bar.bottom() + 6.0;

        let text_clip = Rect::new(body.x, y, body.w, (body.bottom() - y).max(0.0));
        let line_h = 16.0;
        let max_w = (text_clip.w - 12.0).max(40.0);
        let mono = Font::mono(fonts.code);
        let mut cy = text_clip.y - state.bot_panel.scroll;
        let start_cy = cy;

        let box_rect = Rect::new(text_clip.x, text_clip.y, text_clip.w, text_clip.h);
        frame.rect_clipped(box_rect, RADIUS_ROW, p.group_bg, text_clip);

        for raw_line in preview.content.lines() {
            let wrapped = wrap_lines(frame, raw_line, fonts.code, max_w);
            if wrapped.is_empty() {
                cy += line_h;
                continue;
            }
            for line in wrapped {
                if cy + line_h >= text_clip.y - 16.0 && cy <= text_clip.bottom() + 16.0 {
                    let lr = Rect::new(text_clip.x + 6.0, cy, max_w, line_h);
                    frame.text(
                        mono,
                        (lr.x, fonts.ui_baseline(lr, fonts.code)),
                        &line,
                        p.text,
                        text_clip,
                    );
                }
                cy += line_h;
            }
        }
        if preview.truncated {
            cy += 6.0;
            let lr = Rect::new(text_clip.x + 6.0, cy, max_w, line_h);
            frame.text(
                font_small.bold(),
                (lr.x, fonts.ui_baseline(lr, fonts.ui_small)),
                "[已截断 · 仅显示前 64 KiB]",
                p.accent,
                text_clip,
            );
            cy += line_h;
        }
        let header_h = text_clip.y - body.y;
        return header_h + (cy - start_cy + 12.0).max(0.0);
    }

    // 列表模式
    let mut y = body.y - state.bot_panel.scroll;
    let start_y = y;

    if let Some(bot_id) = state.bot_panel.active_bot_id {
        let mut x = body.x;
        for (label, target) in [
            ("+ 文件", HitTarget::HomeEdit(File, tree.root.clone())),
            ("+ 目录", HitTarget::HomeEdit(Folder, tree.root.clone())),
            ("刷新", HitTarget::HomeRefresh),
            ("打开目录", HitTarget::OpenBotFolder(bot_id.to_owned())),
        ] {
            let w = frame.measure(font_small, label) + 12.;
            if x + w > body.right() {
                x = body.x;
                y += 26.;
            }
            let btn = Rect::new(x, y, w, 22.);
            draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
            push_hit(out, btn, body, target);
            x += w + 4.;
        }
        y += 30.;
    }
    if let Some((action, path, field)) = &tree.edit {
        let rel = path.strip_prefix(&tree.root).unwrap_or(path);
        let label = format!("{}  /{}", action.label(), rel.display());
        let line = Rect::new(body.x, y, body.w, 22.);
        frame.text(
            font_small.bold(),
            (line.x, fonts.ui_baseline(line, fonts.ui_small)),
            &label,
            p.text,
            body,
        );
        y += 24.;
        if *action != Delete {
            let input = Rect::new(body.x, y, body.w, 28.);
            draw_text_field_single(
                frame,
                p,
                fonts,
                input,
                field,
                "输入名称",
                state.focus == FocusTarget::HomeName,
                state.ime_preedit,
                body,
            );
            push_hit(out, input, body, HitTarget::HomeInput);
            y += 32.;
        }
        for (dx, label, target) in [
            (0., "取消", HitTarget::HomeCancel),
            (78., action.label(), HitTarget::HomeApply),
        ] {
            let btn = Rect::new(body.x + dx, y, 74., 22.);
            draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
            push_hit(out, btn, body, target);
        }
        y += 30.;
    }
    if state.bot_panel.files.is_empty() {
        let empty = Rect::new(body.x, y, body.w, 34.0);
        frame.rect_clipped(empty, RADIUS_ROW, p.group_bg, body);
        frame.text(
            font_small,
            (empty.x + 10.0, fonts.ui_baseline(empty, fonts.ui_small)),
            "当前 Bot 目录暂无可预览文件",
            p.text_dim,
            body,
        );
        return (empty.bottom() - start_y + 8.0).max(0.0);
    }

    for (title, group) in [
        ("核心配置", crate::BotHomeFileGroup::Core),
        ("记忆", crate::BotHomeFileGroup::Memory),
        ("技能", crate::BotHomeFileGroup::Skill),
        ("其他文件", crate::BotHomeFileGroup::Other),
    ] {
        let entries: Vec<&crate::BotHomeFileEntry> = state
            .bot_panel
            .files
            .iter()
            .filter(|e| e.group == group)
            .collect();
        if entries.is_empty() {
            continue;
        }
        y = draw_bot_panel_section_header(frame, p, fonts, body, y, title, entries.len());
        for entry in entries {
            let row = Rect::new(body.x, y, body.w, 26.0);
            let hovered = row.contains(state.hover.0, state.hover.1)
                && body.contains(state.hover.0, state.hover.1);
            frame.rect_clipped(
                row,
                RADIUS_ROW,
                if hovered { p.hover } else { p.group_bg },
                body,
            );
            push_hit(out, row, body, HitTarget::OpenBotFile(entry.path.clone()));
            let mut right = row.right() - 4.;
            if hovered && !entry.managed {
                for (action, label) in [
                    (Delete, "删除"),
                    (Rename, "改名"),
                    (Folder, "+目录"),
                    (File, "+文件"),
                ] {
                    if !entry.directory && matches!(action, Folder | File) {
                        continue;
                    }
                    let w = frame.measure(font_small, label) + 8.;
                    right -= w;
                    let btn = Rect::new(right, y + 2., w, 22.);
                    draw_bot_panel_pill(
                        frame,
                        p,
                        fonts,
                        btn,
                        body,
                        label,
                        false,
                        false,
                        state.hover,
                    );
                    push_hit(
                        out,
                        btn,
                        body,
                        HitTarget::HomeEdit(action, entry.path.clone()),
                    );
                }
            }
            let x = row.x + 8. + (entry.depth.min(6) as f32) * 12.;
            let prefix = if entry.expanded {
                "▾ "
            } else if entry.directory {
                "▸ "
            } else {
                ""
            };
            let suffix = if entry.managed { " · 托管" } else { "" };
            let label = ellipsize(
                frame,
                &format!("{prefix}{}{suffix}", entry.title),
                fonts.ui_small,
                (right - x - 4.).max(0.),
            );
            frame.text(
                font_small,
                (x, fonts.ui_baseline(row, fonts.ui_small)),
                &label,
                if hovered { p.text } else { p.text_muted },
                body,
            );
            y = row.bottom() + 4.0;
        }
        y += 6.0;
    }

    (y - start_y).max(0.0)
}

fn draw_bot_context_menu(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    menu: &BotMenuState<'_>,
    out: &mut DrawOutput,
) {
    let Some(bot) = state.bots.iter().find(|b| b.id == menu.bot_id) else {
        return;
    };
    let bounds = state.layout.bounds;
    let nav = state.layout.nav;
    let mw = 156.0_f32.min((nav.w - 12.0).max(120.0));
    let row_h = 28.0;
    let sep_h = 9.0;
    let mh = row_h * 7.0 + sep_h + 8.0;
    let max_x = (nav.right() - mw - 6.0).max(nav.x + 4.0);
    let mx = menu.pos.0.clamp(nav.x + 4.0, max_x);
    let my = menu
        .pos
        .1
        .clamp(nav.y + 4.0, (bounds.bottom() - mh - 28.0).max(nav.y + 4.0));
    let card = Rect::new(mx, my, mw, mh);

    // 空白处点击关闭菜单
    out.hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::CloseBotMenu,
    });
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_TAB, bounds);

    let mut y = card.y + 4.0;
    let items: Vec<(String, HitTarget, bool)> = {
        let mut v = Vec::new();
        v.push((
            "打开聊天".to_owned(),
            HitTarget::OpenBot(bot.id.clone()),
            false,
        ));
        v.push((
            "打开 Bot 面板".to_owned(),
            HitTarget::OpenBotPanel(bot.id.clone()),
            false,
        ));
        v.push((
            "新建会话".to_owned(),
            HitTarget::AddBotSession(bot.id.clone()),
            false,
        ));
        v.push((
            "重命名 / 编辑".to_owned(),
            HitTarget::EditBot(bot.id.clone()),
            false,
        ));
        v.push((
            "打开 Bot 目录".to_owned(),
            HitTarget::OpenBotFolder(bot.id.clone()),
            false,
        ));
        v.push((
            if bot.collapsed {
                "展开会话列表".to_owned()
            } else {
                "收起会话列表".to_owned()
            },
            HitTarget::ToggleBot(bot.id.clone()),
            false,
        ));
        v
    };
    for (label, target, danger) in items {
        let r = Rect::new(card.x + 4.0, y, card.w - 8.0, row_h);
        let hovered = r.contains(state.hover.0, state.hover.1);
        if hovered {
            frame.rect_clipped(r, RADIUS_ROW, p.hover, card);
        }
        let col = if danger { p.error } else { p.text };
        frame.text(
            Font::ui(fonts.ui_small),
            (r.x + 10.0, fonts.ui_baseline(r, fonts.ui_small)),
            &label,
            col,
            r,
        );
        out.hits.push(HitRegion { rect: r, target });
        y += row_h;
    }

    // 分隔线
    frame.rect_clipped(
        Rect::new(card.x + 8.0, y + 4.0, (card.w - 16.0).max(0.0), 1.0),
        0.0,
        p.border.alpha(0.45),
        card,
    );
    y += sep_h;

    let del_r = Rect::new(card.x + 4.0, y, card.w - 8.0, row_h);
    if del_r.contains(state.hover.0, state.hover.1) {
        frame.rect_clipped(del_r, RADIUS_ROW, p.hover, card);
    }
    frame.text(
        Font::ui(fonts.ui_small),
        (del_r.x + 10.0, fonts.ui_baseline(del_r, fonts.ui_small)),
        "删除 Bot",
        p.error,
        del_r,
    );
    out.hits.push(HitRegion {
        rect: del_r,
        target: HitTarget::DeleteBot(bot.id.clone()),
    });
}

fn quota_tint(p: &Palette, remaining_pct: Option<f64>) -> Color {
    match remaining_pct {
        Some(pct) if pct < 20.0 => p.error,
        Some(pct) if pct < 50.0 => p.warning,
        Some(_) => p.text_muted,
        None => p.text_dim,
    }
}

fn compact_quota_label(
    snap: &winc_ade_runtime::AgentQuotaSnapshot,
    now: u64,
) -> (String, Option<f64>) {
    // 按模型组分组（保留插入顺序），避免多分组后端因单个已耗尽组误显 0%。
    let mut groups: Vec<(&str, Vec<&winc_ade_runtime::QuotaBucket>)> = Vec::new();
    for bucket in &snap.buckets {
        if let Some((_, list)) = groups.iter_mut().find(|(g, _)| *g == bucket.group.as_str()) {
            list.push(bucket);
        } else {
            groups.push((bucket.group.as_str(), vec![bucket]));
        }
    }

    let cmp_bucket = |a: &&winc_ade_runtime::QuotaBucket, b: &&winc_ade_runtime::QuotaBucket| {
        a.remaining_pct
            .partial_cmp(&b.remaining_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.window_minutes.cmp(&b.window_minutes))
    };

    let mut available_bottlenecks: Vec<&winc_ade_runtime::QuotaBucket> = Vec::new();
    let mut earliest_exhausted_reset: Option<u64> = None;

    for (_, buckets) in groups {
        // 已耗尽窗口：remaining_pct <= 0 且重置时间在未来；组恢复时间取最晚。
        let exhausted_reset = buckets
            .iter()
            .filter(|b| b.remaining_pct <= 0.0)
            .filter_map(|b| b.resets_at.filter(|&ts| ts > now))
            .max();
        if let Some(group_reset) = exhausted_reset {
            earliest_exhausted_reset =
                Some(earliest_exhausted_reset.map_or(group_reset, |cur| cur.min(group_reset)));
            continue;
        }

        // 排除“已过期且为 0%”的窗口；若全部被排除则视为可用但无活跃限制。
        // 底部徽章优先展示 5h 额度（window_minutes == 300），不存在时回落到最短窗口。
        let active_buckets: Vec<&winc_ade_runtime::QuotaBucket> = buckets
            .iter()
            .copied()
            .filter(|b| !(b.remaining_pct <= 0.0 && b.resets_at.is_some_and(|ts| ts <= now)))
            .collect();
        let active_best = active_buckets
            .iter()
            .copied()
            .find(|b| b.window_minutes == 300)
            .or_else(|| {
                active_buckets.into_iter().min_by(|a, b| {
                    a.window_minutes.cmp(&b.window_minutes).then_with(|| {
                        a.remaining_pct
                            .partial_cmp(&b.remaining_pct)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                })
            });
        if let Some(bucket) = active_best {
            available_bottlenecks.push(bucket);
        }
    }

    if let Some(bucket) = available_bottlenecks.into_iter().min_by(cmp_bucket) {
        let mut text = format!("{:.0}%", bucket.remaining_pct);
        if let Some(reset) = bucket.resets_at {
            text.push(' ');
            text.push_str(&winc_ade_runtime::format_countdown(reset, now));
        }
        return (text, Some(bucket.remaining_pct));
    }

    if let Some(reset) = earliest_exhausted_reset {
        let text = format!("0% {}", winc_ade_runtime::format_countdown(reset, now));
        return (text, Some(0.0));
    }

    if snap.error.is_some() {
        ("!".to_owned(), None)
    } else {
        ("已连接".to_owned(), None)
    }
}

/// 在所有原生挂载面板之上绘制底部 CLI Agent 额度详情浮窗（含进度条与重置倒计时）。
#[allow(clippy::too_many_arguments)] // Explicit geometry and live quota state.
pub fn draw_quota_popover_overlay(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    bounds: Rect,
    anchor: Option<Rect>,
    hover: (f32, f32),
    quotas: &[winc_ade_runtime::AgentQuotaSnapshot],
    refreshing: bool,
    now: u64,
) -> Vec<HitRegion> {
    let mut hits = Vec::new();
    // 空白处点击关闭浮窗
    hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::CloseQuotaPopover,
    });

    let pad = 12.0;
    let card_w = 340.0_f32.min((bounds.w - 24.0).max(240.0));
    let header_h = 30.0;
    let mut body_h = 8.0;
    for snap in quotas {
        body_h += 24.0; // Agent title row
        if snap.buckets.is_empty() {
            body_h += 22.0;
        } else {
            body_h += snap.buckets.len() as f32 * 34.0;
        }
        body_h += 10.0;
    }
    if quotas.is_empty() {
        body_h += 28.0;
    }
    let card_h = (header_h + body_h + pad * 0.5).min((bounds.h - 48.0).max(120.0));
    let anchor_x = anchor.map_or(bounds.x + 12.0, |r| r.x);
    let anchor_y = anchor.map_or(bounds.bottom() - winc_theme::STATUS_HEIGHT - 6.0, |r| {
        r.y - 6.0
    });
    let x = anchor_x.clamp(
        bounds.x + 8.0,
        (bounds.right() - card_w - 8.0).max(bounds.x + 8.0),
    );
    let y = (anchor_y - card_h).clamp(
        bounds.y + 8.0,
        (bounds.bottom() - card_h - 8.0).max(bounds.y + 8.0),
    );
    let card = Rect::new(x, y, card_w, card_h);

    // 柔和阴影 + 卡片底色
    frame.rect_clipped(
        Rect::new(card.x + 1.0, card.y + 3.0, card.w, card.h),
        RADIUS_ISLAND,
        Color::hex(0x000000).alpha(0.18),
        bounds,
    );
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_ISLAND, bounds);

    // 拦截卡片内部空白点击，避免误关闭
    hits.push(HitRegion {
        rect: card,
        target: HitTarget::ConsumeOverlay,
    });

    // 顶部标题与刷新按钮
    let hdr = Rect::new(card.x + pad, card.y + 4.0, card.w - pad * 2.0, header_h);
    frame.text(
        Font::ui(fonts.ui),
        (hdr.x, fonts.ui_baseline(hdr, fonts.ui)),
        "已连接 CLI Agent 额度",
        p.text,
        hdr,
    );
    let refresh_label = if refreshing { "刷新中…" } else { "刷新" };
    let rw = frame.measure(Font::ui(fonts.ui_small), refresh_label) + 16.0;
    let refresh_r = Rect::new(hdr.right() - rw, hdr.y + 5.0, rw, 20.0);
    draw_pill_button(
        frame,
        p,
        fonts,
        refresh_r,
        refresh_label,
        false,
        hover,
        card,
    );
    if !refreshing {
        hits.push(HitRegion {
            rect: refresh_r,
            target: HitTarget::RefreshAgentQuotas,
        });
    }

    let mut cy = hdr.bottom() + 2.0;
    frame.rect_clipped(
        Rect::new(card.x + pad, cy, card.w - pad * 2.0, 1.0),
        0.0,
        p.border.alpha(0.45),
        card,
    );
    cy += 8.0;

    if quotas.is_empty() {
        let r = Rect::new(card.x + pad, cy, card.w - pad * 2.0, 24.0);
        frame.text(
            Font::ui(fonts.ui_small),
            (r.x, fonts.ui_baseline(r, fonts.ui_small)),
            "暂无已连接的 CLI Agent",
            p.text_dim,
            r,
        );
        return hits;
    }

    let inner_w = card.w - pad * 2.0;
    for (idx, snap) in quotas.iter().enumerate() {
        if idx > 0 {
            frame.rect_clipped(
                Rect::new(card.x + pad, cy - 4.0, inner_w, 1.0),
                0.0,
                p.border.alpha(0.3),
                card,
            );
            cy += 4.0;
        }
        let title_r = Rect::new(card.x + pad, cy, inner_w, 20.0);
        draw_client_icon(
            frame,
            snap.backend.key(),
            (title_r.x + 7.0, title_r.y + title_r.h * 0.5),
            13.0,
            p.text,
            card,
        );
        let name = snap.backend.name();
        frame.text(
            Font::ui(fonts.ui_small),
            (title_r.x + 20.0, fonts.ui_baseline(title_r, fonts.ui_small)),
            name,
            p.text,
            title_r,
        );
        if let Some(tier) = snap.tier.as_deref() {
            let tw = frame.measure(Font::ui(fonts.ui_small), tier);
            frame.text(
                Font::ui(fonts.ui_small),
                (
                    title_r.right() - tw,
                    fonts.ui_baseline(title_r, fonts.ui_small),
                ),
                tier,
                p.text_dim,
                title_r,
            );
        }
        cy += 22.0;

        if snap.buckets.is_empty() {
            let msg = snap.error.as_deref().unwrap_or("当前后端暂未上报账号额度");
            let r = Rect::new(card.x + pad + 4.0, cy, inner_w - 4.0, 18.0);
            frame.text(
                Font::ui(fonts.ui_small),
                (r.x, fonts.ui_baseline(r, fonts.ui_small)),
                msg,
                if snap.error.is_some() {
                    p.warning
                } else {
                    p.text_dim
                },
                card,
            );
            cy += 24.0;
            continue;
        }

        for bucket in &snap.buckets {
            let row = Rect::new(card.x + pad + 2.0, cy, inner_w - 4.0, 18.0);
            let left_label = if bucket.group.eq_ignore_ascii_case(name) {
                bucket.label.clone()
            } else {
                format!("{} · {}", bucket.group, bucket.label)
            };
            let right_label = match bucket.resets_at {
                Some(ts) => format!(
                    "{:.0}% 剩余 · {}",
                    bucket.remaining_pct,
                    winc_ade_runtime::format_countdown(ts, now)
                ),
                None => format!("{:.0}% 剩余", bucket.remaining_pct),
            };
            let rw = frame.measure(Font::ui(fonts.ui_small), &right_label);
            let fg = quota_tint(p, Some(bucket.remaining_pct));
            frame.text(
                Font::ui(fonts.ui_small),
                (row.x, fonts.ui_baseline(row, fonts.ui_small)),
                &left_label,
                p.text_muted,
                Rect::new(row.x, row.y, (row.w - rw - 8.0).max(0.0), row.h),
            );
            frame.text(
                Font::ui(fonts.ui_small),
                (row.right() - rw, fonts.ui_baseline(row, fonts.ui_small)),
                &right_label,
                fg,
                row,
            );
            // 进度条（展示剩余占比）
            let track = Rect::new(row.x, row.bottom() + 2.0, row.w, 6.0);
            frame.rect_clipped(track, 3.0, p.border.alpha(0.35), card);
            let frac = (bucket.remaining_pct / 100.0).clamp(0.0, 1.0) as f32;
            if frac > 0.005 {
                let fill_color = if bucket.remaining_pct < 20.0 {
                    p.error
                } else if bucket.remaining_pct < 50.0 {
                    p.warning
                } else {
                    p.accent
                };
                frame.rect_clipped(
                    Rect::new(track.x, track.y, (track.w * frac).max(4.0), track.h),
                    3.0,
                    fill_color,
                    track,
                );
            }
            cy += 34.0;
        }
        cy += 6.0;
    }

    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_folder_svg_uses_current_color() {
        assert!(REPO_FOLDER_SVG.contains("<svg"));
        assert!(REPO_FOLDER_SVG.contains("currentColor"));
    }

    #[test]
    fn repository_badge_scales_at_avatar_bottom_left() {
        for (compact, size, diameter, offset, icon) in [
            (false, 32.0, 14.0, 1.5, 8.5),
            (true, 22.0, 11.0, 1.0, 6.5),
        ] {
            let avatar = Rect::new(20.0, 40.0, size, size);
            let (badge, icon_size) = repository_badge_geometry(avatar, compact);
            assert_eq!((badge.w, badge.h), (diameter, diameter));
            assert_eq!(badge.x, avatar.x - offset);
            assert_eq!(badge.bottom(), avatar.bottom() + offset);
            assert_eq!(icon_size, icon);
            assert!(icon_size < badge.w);
        }
    }

    #[test]
    fn project_badge_colors_avoid_collisions_and_skip_home() {
        let mut projects = vec![ProjectRecord {
            root: PathBuf::from("/home"),
            name: "Home".to_owned(),
            last_opened_at: 1,
            color: None,
            backend: None,
        }];
        for i in 0..10 {
            projects.push(ProjectRecord {
                root: PathBuf::from(format!("/repo/proj-{i}")),
                name: format!("proj-{i}"),
                last_opened_at: i as u64,
                color: None,
                backend: None,
            });
        }
        let slots = resolve_project_badge_colors(&projects, 10);
        assert_eq!(slots.len(), 11);
        let mut seen = BTreeSet::new();
        for &slot in &slots[1..] {
            assert!(slot < 10);
            assert!(seen.insert(slot), "duplicate project badge slot {slot}");
        }
        assert_eq!(seen.len(), 10);
    }

    #[test]
    fn project_badge_colors_preserve_explicit_slot() {
        let projects = vec![
            ProjectRecord {
                root: PathBuf::from("/repo/a"),
                name: "alpha".to_owned(),
                last_opened_at: 1,
                color: Some(7),
                backend: None,
            },
            ProjectRecord {
                root: PathBuf::from("/repo/b"),
                name: "beta".to_owned(),
                last_opened_at: 2,
                color: None,
                backend: None,
            },
        ];
        let slots = resolve_project_badge_colors(&projects, 10);
        assert_eq!(slots[0], 7);
        assert_ne!(slots[1], 7);
    }

    #[test]
    fn client_picker_popover_stays_inside_nav_and_flips_up_near_bottom() {
        let nav = Rect::new(6.0, 6.0, 220.0, 400.0);
        // 锚点靠近右侧中部：向右对齐展开在下方且不越出 nav 右边界。
        let mid_anchor = Rect::new(196.0, 120.0, 18.0, 18.0);
        let mid_pop = client_picker_popover_rect(mid_anchor, nav, true, 4);
        assert!(mid_pop.x >= nav.x + 4.0);
        assert!(mid_pop.right() <= nav.right() - 6.0 + 0.01);
        assert!(mid_pop.y >= mid_anchor.bottom());
        assert!(mid_pop.bottom() <= nav.bottom() - 4.0 + 0.01);

        // 锚点靠近底部：自动向上翻转，不越出 nav 底边界。
        let bottom_anchor = Rect::new(196.0, 370.0, 18.0, 18.0);
        let bottom_pop = client_picker_popover_rect(bottom_anchor, nav, true, 4);
        assert!(bottom_pop.x >= nav.x + 4.0);
        assert!(bottom_pop.right() <= nav.right() - 6.0 + 0.01);
        assert!(bottom_pop.bottom() <= bottom_anchor.y);
        assert!(bottom_pop.y >= nav.y + 4.0);
    }

    #[test]
    fn bot_modal_height_fits_three_line_prompt_and_bottom_buttons() {
        let fonts = ShellFonts {
            ui: 13.0,
            ui_small: 12.0,
            code: 13.0,
            ui_ascent: 14.0,
            ui_descent: 4.0,
            ui_line_height: 19.0,
            ui_cap_height: 10.0,
            mono_line_height: 19.0,
        };
        let prompt_h = bot_modal_prompt_height(fonts);
        let line_h = bot_modal_prompt_line_height(fonts);
        assert!(prompt_h >= 3.0 * line_h + 12.0);

        let modal_h = bot_modal_height(prompt_h);
        let actions_bottom = BOT_MODAL_TOP_PAD
            + BOT_MODAL_HEADER_STEP
            + BOT_MODAL_NAME_STEP
            + BOT_MODAL_AVATAR_STEP
            + BOT_MODAL_COLOR_STEP
            + BOT_MODAL_CLIENT_STEP
            + BOT_MODAL_PROMPT_LABEL_STEP
            + prompt_h
            + BOT_MODAL_PROMPT_GAP
            + BOT_MODAL_DIR_STEP
            + BOT_MODAL_MEMORY_STEP
            + BOT_MODAL_ACTIONS_H;
        assert!((modal_h - actions_bottom - BOT_MODAL_BOTTOM_PAD).abs() < 0.01);
        assert!(modal_h > 438.0);
    }

    #[test]
    fn same_path_handles_slashes_and_case() {
        assert!(same_path(
            Path::new("G:/code/Winc.worktrees/ade-fix"),
            Path::new("G:\\code\\Winc.worktrees\\ade-fix\\")
        ));
        #[cfg(windows)]
        assert!(same_path(
            Path::new("g:\\code\\winc.worktrees\\ade-fix"),
            Path::new("G:/code/Winc.worktrees/ADE-FIX")
        ));
        assert!(!same_path(
            Path::new("G:/code/Winc.worktrees/ade-fix-1"),
            Path::new("G:/code/Winc.worktrees/ade-fix-2")
        ));
    }

    #[test]
    fn nav_top_geometry_keeps_inbox_pinned_and_collapses_search() {
        for width in [1280.0, 740.0] {
            let layout = AdeLayout::compute(Rect::new(0.0, 0.0, width, 700.0), true);
            let clip = layout.nav.inset(1.0, 1.0);
            for controls_left_inset in [0.0, 80.0] {
                for badge_w in [0.0, 22.0] {
                    let collapsed = nav_top_geometry(
                        layout.nav,
                        clip,
                        10.0,
                        controls_left_inset,
                        badge_w,
                        false,
                        false,
                    );
                    assert_eq!(collapsed.header.y, layout.nav.y);
                    assert_eq!(collapsed.header.h, TOP_BAR);
                    assert!(collapsed.inbox.y < DRAG_STRIP_HEIGHT);
                    assert!(collapsed.inbox.bottom() <= collapsed.header.bottom());
                    if controls_left_inset == 0.0 {
                        let brand = collapsed.brand.expect("brand should show without left controls");
                        assert!(brand.right() <= collapsed.inbox.x);
                    } else {
                        assert!(collapsed.brand.is_none());
                        assert!(collapsed.inbox.x >= controls_left_inset);
                    }
                    if badge_w == 0.0 {
                        assert!(collapsed.badge.is_none());
                        assert_eq!(collapsed.inbox.w, BUTTON_SMALL);
                    } else {
                        let badge = collapsed.badge.expect("badge should fit in inbox button");
                        assert!(badge.x >= collapsed.inbox.x);
                        assert!(badge.right() <= collapsed.inbox.right());
                    }
                    assert!(collapsed.search.is_none());
                    assert!(collapsed.clear.is_none());
                    assert_eq!(collapsed.list.y, collapsed.header.bottom() + 6.0);

                    let expanded_empty = nav_top_geometry(
                        layout.nav,
                        clip,
                        10.0,
                        controls_left_inset,
                        badge_w,
                        true,
                        false,
                    );
                    let search_rect = expanded_empty.search.expect("search should be visible");
                    assert_eq!(expanded_empty.inbox, collapsed.inbox);
                    assert_eq!(expanded_empty.badge, collapsed.badge);
                    assert!(expanded_empty.clear.is_none());
                    assert!(search_rect.y >= expanded_empty.header.bottom());
                    assert_eq!(expanded_empty.list.y, search_rect.bottom() + 8.0);
                    assert!(expanded_empty.list.y > collapsed.list.y);

                    let expanded_query = nav_top_geometry(
                        layout.nav,
                        clip,
                        10.0,
                        controls_left_inset,
                        badge_w,
                        true,
                        true,
                    );
                    let clear_rect = expanded_query
                        .clear
                        .expect("clear button should be visible");
                    assert!(clear_rect.x >= search_rect.x);
                    assert!(clear_rect.right() <= search_rect.right());
                    assert!(clear_rect.y >= search_rect.y);
                    assert!(clear_rect.bottom() <= search_rect.bottom());
                }
            }
        }
        assert_eq!(inbox_badge_label(0), None);
        assert_eq!(inbox_badge_label(7).as_deref(), Some("7"));
        assert_eq!(inbox_badge_label(99).as_deref(), Some("99"));
        assert_eq!(inbox_badge_label(100).as_deref(), Some("99+"));
    }

    #[test]
    fn compact_quota_label_scopes_multigroup_and_ignores_expired_zero() {
        use winc_ade_runtime::{AgentQuotaSnapshot, QuotaBucket, format_countdown};
        let now = 1_700_000_000;

        // 1) Antigravity 双组：Gemini 可用（周 27%、5h 39%），Claude/GPT 的 5h 已耗尽 → 底部优先显示 Gemini 的 5h 额度 39%。
        let gemini_week_reset = now + 86_400;
        let gemini_5h_reset = now + 3_600;
        let snap_multi = AgentQuotaSnapshot {
            backend: Backend::Antigravity,
            tier: None,
            buckets: vec![
                QuotaBucket {
                    group: "Gemini Models".to_owned(),
                    label: "周".to_owned(),
                    window_minutes: 10_080,
                    remaining_pct: 27.0,
                    resets_at: Some(gemini_week_reset),
                    note: None,
                },
                QuotaBucket {
                    group: "Gemini Models".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 39.0,
                    resets_at: Some(gemini_5h_reset),
                    note: None,
                },
                QuotaBucket {
                    group: "Claude and GPT models".to_owned(),
                    label: "周".to_owned(),
                    window_minutes: 10_080,
                    remaining_pct: 50.0,
                    resets_at: Some(now + 86_400),
                    note: None,
                },
                QuotaBucket {
                    group: "Claude and GPT models".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 0.0,
                    resets_at: Some(now + 2 * 3_600 + 18 * 60),
                    note: None,
                },
            ],
            updated_at: now,
            error: None,
        };
        let (label, pct) = compact_quota_label(&snap_multi, now);
        assert_eq!(pct, Some(39.0));
        assert_eq!(
            label,
            format!("39% {}", format_countdown(gemini_5h_reset, now))
        );

        // 2) 双组全部耗尽：组内取最晚重置时间，跨组取最早恢复时间。
        let group_a_5h = now + 2 * 3_600;
        let group_a_week = now + 10 * 3_600;
        let group_b_5h = now + 4 * 3_600;
        let snap_all_exhausted = AgentQuotaSnapshot {
            backend: Backend::Antigravity,
            tier: None,
            buckets: vec![
                QuotaBucket {
                    group: "Gemini Models".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 0.0,
                    resets_at: Some(group_a_5h),
                    note: None,
                },
                QuotaBucket {
                    group: "Gemini Models".to_owned(),
                    label: "周".to_owned(),
                    window_minutes: 10_080,
                    remaining_pct: 0.0,
                    resets_at: Some(group_a_week),
                    note: None,
                },
                QuotaBucket {
                    group: "Claude and GPT models".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 0.0,
                    resets_at: Some(group_b_5h),
                    note: None,
                },
            ],
            updated_at: now,
            error: None,
        };
        let (label, pct) = compact_quota_label(&snap_all_exhausted, now);
        assert_eq!(pct, Some(0.0));
        assert_eq!(label, format!("0% {}", format_countdown(group_b_5h, now)));

        // 3) 单组 0% 但 resets_at <= now（已过期）→ 回落到未过期窗口或“已连接”。
        let snap_expired_only = AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: vec![QuotaBucket {
                group: "Codex".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 0.0,
                resets_at: Some(now),
                note: None,
            }],
            updated_at: now,
            error: None,
        };
        assert_eq!(
            compact_quota_label(&snap_expired_only, now),
            ("已连接".to_owned(), None)
        );

        let valid_reset = now + 7_200;
        let snap_expired_with_valid = AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: vec![
                QuotaBucket {
                    group: "Codex".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 0.0,
                    resets_at: Some(now - 10),
                    note: None,
                },
                QuotaBucket {
                    group: "Codex".to_owned(),
                    label: "周".to_owned(),
                    window_minutes: 10_080,
                    remaining_pct: 42.0,
                    resets_at: Some(valid_reset),
                    note: None,
                },
            ],
            updated_at: now,
            error: None,
        };
        let (label, pct) = compact_quota_label(&snap_expired_with_valid, now);
        assert_eq!(pct, Some(42.0));
        assert_eq!(label, format!("42% {}", format_countdown(valid_reset, now)));
    }

    #[test]
    fn bot_nav_status_respects_priority() {
        let make =
            |bot_id: Option<&str>, waiting: bool, failed: bool, running: bool| ShellAgentSession {
                worktree: PathBuf::from("shared"),
                bot_id: bot_id.map(str::to_owned),
                dispatch_id: None,
                backend_key: "codex",
                id: "s".into(),
                title: String::new(),
                active: false,
                selected_in_worktree: false,
                running,
                waiting,
                failed,
                error_code: None,
                retry_at: None,
                order: 0,
                completed_at: None,
            };
        let empty = BTreeSet::new();
        let mut unread = BTreeSet::new();
        unread.insert("bot-1");

        // 无会话且未读为空 -> None
        assert_eq!(bot_nav_status("bot-1", &[], &empty), None);
        // 其他 bot 的会话不影响当前 bot
        assert_eq!(
            bot_nav_status("bot-1", &[make(Some("bot-2"), true, true, true)], &empty),
            None
        );
        // completed
        assert_eq!(
            bot_nav_status("bot-1", &[], &unread),
            Some(BotNavStatus::Completed)
        );
        // running > completed
        assert_eq!(
            bot_nav_status("bot-1", &[make(Some("bot-1"), false, false, true)], &unread),
            Some(BotNavStatus::Running)
        );
        // failed > running > completed
        assert_eq!(
            bot_nav_status(
                "bot-1",
                &[
                    make(Some("bot-1"), false, false, true),
                    make(Some("bot-1"), false, true, false),
                ],
                &unread,
            ),
            Some(BotNavStatus::Failed)
        );
        // waiting > failed > running > completed
        assert_eq!(
            bot_nav_status(
                "bot-1",
                &[
                    make(Some("bot-1"), false, true, true),
                    make(Some("bot-1"), true, false, false),
                ],
                &unread,
            ),
            Some(BotNavStatus::Waiting)
        );
    }

    #[test]
    fn welcome_brand_copy_matches_krabo_spec() {
        assert_eq!(WELCOME_BRAND_TITLE, "Krabo");
        assert_eq!(WELCOME_BRAND_TAGLINE, "一个人，一支 AI 研发团队");
        assert_eq!(
            WELCOME_HINT,
            "点击左侧工作区自动打开默认会话，或点击顶部 + 选择客户端新建"
        );
    }

    #[test]
    fn welcome_layout_adapts_wide_and_narrow_panes() {
        let fonts = ShellFonts::default();

        // 宽屏：双按钮并排且居中在主体区内。
        let wide = Rect::new(260.0, 36.0, 980.0, 720.0);
        let wl_wide = compute_welcome_layout(wide, fonts, 1, 1);
        assert!(!wl_wide.stacked_buttons);
        assert_eq!(wl_wide.logo.w, 64.0);
        assert!(wl_wide.logo.y >= wide.y);
        assert!(wl_wide.add_project.x >= wide.x);
        assert!(wl_wide.new_session.right() <= wide.right());
        assert!(wl_wide.new_session.bottom() <= wide.bottom());
        assert!((wl_wide.add_project.y - wl_wide.new_session.y).abs() < 0.01);
        assert!(wl_wide.add_project.right() < wl_wide.new_session.x);
        assert!(wl_wide.logo.bottom() < wl_wide.title_row.y);
        assert!(wl_wide.title_row.bottom() < wl_wide.tagline_y);
        assert!(wl_wide.tagline_y < wl_wide.hint_y);
        assert!(wl_wide.hint_y < wl_wide.add_project.y);

        // 极窄面板：双按钮自动纵向堆叠，且所有元素均不越界、不重叠。
        let narrow = Rect::new(10.0, 36.0, 190.0, 420.0);
        let wl_narrow = compute_welcome_layout(narrow, fonts, 2, 3);
        assert!(wl_narrow.stacked_buttons);
        assert!(wl_narrow.logo.w <= 40.0);
        assert!(wl_narrow.logo.x >= narrow.x && wl_narrow.logo.right() <= narrow.right());
        assert!(wl_narrow.add_project.x >= narrow.x);
        assert!(wl_narrow.add_project.right() <= narrow.right());
        assert!(wl_narrow.new_session.x >= narrow.x);
        assert!(wl_narrow.new_session.right() <= narrow.right());
        assert!(wl_narrow.add_project.bottom() < wl_narrow.new_session.y);
        assert!(wl_narrow.new_session.bottom() <= narrow.bottom());

        // 超矮面板：起点夹紧到 body.y 下方，不会侵入顶部标签栏。
        let short = Rect::new(0.0, 36.0, 600.0, 140.0);
        let wl_short = compute_welcome_layout(short, fonts, 1, 1);
        assert!(wl_short.logo.y >= short.y);
    }

    #[test]
    fn krabo_logo_matches_icon_svg_geometry_and_colors() {
        let size = 128.0_f32;
        let bg = Color::hex(0xFFFFFF);
        let mut renderer = cpui_render::Renderer::offscreen(size, size, 1.0, bg).unwrap();
        let rect = Rect::new(0.0, 0.0, size, size);
        renderer.draw(|frame| draw_krabo_logo(frame, rect, rect));
        let snapshot = renderer.snapshot().expect("offscreen snapshot");
        let px = |svg_x: f32, svg_y: f32| -> [u8; 3] {
            let x = (svg_x * size / KRABO_ICON_VIEWBOX).round() as usize;
            let y = (svg_y * size / KRABO_ICON_VIEWBOX).round() as usize;
            let p = snapshot.pixels[y * snapshot.width as usize + x];
            [((p >> 16) & 0xFF) as u8, ((p >> 8) & 0xFF) as u8, (p & 0xFF) as u8]
        };
        let near = |got: [u8; 3], want: [u8; 3]| {
            got.iter()
                .zip(want)
                .all(|(a, b)| a.abs_diff(b) <= 6)
        };
        let coral = [0xFD, 0x55, 0x41];
        let ink = [0x06, 0x0D, 0x30];
        let white = [0xFF, 0xFF, 0xFF];

        // 外部圆角留白应保持背景色。
        assert!(near(px(20.0, 20.0), white), "outer corner should stay bg");
        // 圆角珊瑚底块。
        assert!(near(px(512.0, 160.0), coral), "tile top should be coral");
        assert!(near(px(512.0, 864.0), coral), "tile bottom should be coral");
        // 左/右圆角尖括号与双胶囊眼应为深海军蓝 #060D30。
        assert!(near(px(181.0, 512.0), ink), "left bracket apex should be ink");
        assert!(near(px(843.0, 512.0), ink), "right bracket apex should be ink");
        assert!(near(px(440.5, 512.0), ink), "left capsule eye should be ink");
        assert!(near(px(583.5, 512.0), ink), "right capsule eye should be ink");
        // 双眼之间与括号和眼之间应透出珊瑚底色。
        assert!(near(px(512.0, 512.0), coral), "gap between eyes should be coral");
        assert!(near(px(330.0, 512.0), coral), "gap beside left eye should be coral");
    }

    #[test]
    fn welcome_screen_renders_in_dark_and_light_across_widths() {
        let fonts = ShellFonts::default();
        for (name, palette) in [("dark", &winc_theme::DARK), ("light", &winc_theme::LIGHT)] {
            for (w, h) in [(1280.0_f32, 800.0_f32), (740.0, 600.0), (420.0, 480.0)] {
                let mut renderer =
                    cpui_render::Renderer::offscreen(w, h, 1.0, palette.frame_bg).unwrap();
                let bounds = Rect::new(0.0, 0.0, w, h);
                let layout = AdeLayout::compute(bounds, false);
                let body = Rect::new(
                    layout.main.x + 1.0,
                    layout.main.y + 1.0 + PANE_HEADER_HEIGHT.min(layout.main.h - 2.0),
                    (layout.main.w - 2.0).max(0.0),
                    (layout.main.h - 2.0 - PANE_HEADER_HEIGHT.min(layout.main.h - 2.0)).max(0.0),
                );
                let mut out = DrawOutput::default();
                renderer.draw(|frame| {
                    frame.rect(layout.main, palette.editor_bg);
                    draw_welcome_state(frame, palette, fonts, body, (-1.0, -1.0), &mut out);
                });
                let add_btn = out
                    .hits
                    .iter()
                    .find(|hit| matches!(hit.target, HitTarget::AddProject))
                    .unwrap_or_else(|| panic!("{name} {w}x{h} missing AddProject hit"))
                    .rect;
                let session_btn = out
                    .hits
                    .iter()
                    .find(|hit| matches!(hit.target, HitTarget::ToggleClientPicker))
                    .unwrap_or_else(|| panic!("{name} {w}x{h} missing ToggleClientPicker hit"))
                    .rect;
                assert!(
                    add_btn.x >= body.x && add_btn.right() <= body.right(),
                    "{name} {w}x{h} add_btn overflow: {add_btn:?} vs {body:?}"
                );
                assert!(
                    session_btn.x >= body.x && session_btn.right() <= body.right(),
                    "{name} {w}x{h} session_btn overflow: {session_btn:?} vs {body:?}"
                );
                assert!(
                    add_btn.intersect(session_btn).w <= 0.0
                        || add_btn.intersect(session_btn).h <= 0.0,
                    "{name} {w}x{h} welcome buttons should not overlap"
                );
                let snapshot = renderer.snapshot().expect("offscreen snapshot");
                let coral_pixels = snapshot
                    .pixels
                    .iter()
                    .filter(|&&p| {
                        let r = ((p >> 16) & 0xFF) as u8;
                        let g = ((p >> 8) & 0xFF) as u8;
                        let b = (p & 0xFF) as u8;
                        r.abs_diff(0xFD) <= 8 && g.abs_diff(0x55) <= 8 && b.abs_diff(0x41) <= 8
                    })
                    .count();
                assert!(
                    coral_pixels > 100,
                    "{name} {w}x{h} should render visible Krabo 01 coral logo (got {coral_pixels})"
                );
            }
        }
    }

    #[test]
    fn worktree_header_status_respects_priority() {
        let make = |waiting: bool, failed: bool, running: bool| ShellAgentSession {
            worktree: PathBuf::from("shared"),
            bot_id: None,
            dispatch_id: None,
            backend_key: "codex",
            id: "s".into(),
            title: String::new(),
            active: false,
            selected_in_worktree: false,
            running,
            waiting,
            failed,
            error_code: None,
            retry_at: None,
            order: 0,
            completed_at: None,
        };
        let idle = make(false, false, false);
        let running = make(false, false, true);
        let failed = make(false, true, false);
        let waiting = make(true, false, false);
        assert_eq!(worktree_header_status(&[], false, false), None);
        assert_eq!(
            worktree_header_status(&[], false, true),
            Some(BotNavStatus::Completed)
        );
        assert_eq!(worktree_header_status(&[&idle], false, false), None);
        for completed in [false, true] {
            assert_eq!(
                worktree_header_status(&[], true, completed),
                Some(BotNavStatus::Running)
            );
            assert_eq!(
                worktree_header_status(&[&running], false, completed),
                Some(BotNavStatus::Running)
            );
            for fallback_running in [false, true] {
                assert_eq!(
                    worktree_header_status(&[&running, &failed], fallback_running, completed),
                    Some(BotNavStatus::Failed)
                );
                assert_eq!(
                    worktree_header_status(
                        &[&running, &failed, &waiting],
                        fallback_running,
                        completed,
                    ),
                    Some(BotNavStatus::Waiting)
                );
            }
        }
    }
}
