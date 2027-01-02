//! Winc ADE 桌面外壳实现。
//!
//! 在 `winc-ade-app` 中提供原生可交互工作台：顶部操作栏（后端切换、添加项目、
//! 新建会话、Diff 抽屉开关、独立基础设置）、左侧固定导航（收件箱、项目与 Worktree、
//! Bot 与会话列表）、中间主区（会话对话与内联审批/提问/输入区，或收件箱视图）以及右侧可折叠
//! 面板（Diff 抽屉 / Bot 详情 / 内嵌终端）。

pub mod avatars;
pub mod draw;
mod home_tree;
pub use home_tree::HomeAction;
pub mod layout;
mod nav_tree_prefs;
mod schedules;
use winc_ade_runtime::BotItemKind;
use winc_ade_runtime::delivery::{Ledger, Ticket};
mod bootstrap;
mod bot_data;
mod external_workspace;
#[cfg(test)]
mod tests;
mod worktrees;

pub use bootstrap::{
    APP_TITLE, APP_USER_MODEL_ID, INSTANCE_NAME, KRABO_APP_TITLE, KRABO_INSTANCE_NAME,
    shell_factory, shell_options,
};
use bootstrap::*;
pub use bot_data::{
    BOT_FILE_PREVIEW_MAX_BYTES, BotFilePreview, BotHomeFileEntry, BotHomeFileGroup, BotItemGroups,
    BotItemInlineAction, collect_bot_home_files, count_open_items_by_bot, partition_bot_dispatches,
    partition_bot_items, read_bot_file_preview,
};
use bot_data::*;
pub use external_workspace::{ExternalWorkspace, external_paths_equal};
use worktrees::*;


use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpui_render::{Frame, Rect};
use winc_i18n::t;
use winc_ade_runtime::{
    AgentQuotaSnapshot, Backend, BotHomePaths, BotItemRecord, BotItemStatus, BotRecord,
    BotSyncError, BotSyncOutcome, DispatchRecord, DispatchRequest, DispatchStatus,
    ElicitationResponse, EmbeddedIpcHandle, PermissionMode, QuotaBucket, RuntimeClient,
    RuntimeCommand, RuntimeConfig, RuntimeEvent, RuntimeSnapshot, SavedAgentTab, ScheduleRecord,
    SessionRecord, UiPreferences, WorktreeRecord, ade_state_path, backend_from_key,
    build_bot_context_with_workspaces, default_discovery_path, discover_bots_in_root,
    ensure_bot_home, ensure_bots_root_gitignore, format_window_label, merge_discovered_bots,
    normalize_repo_url, probe_agy_quota, probe_codex_quota, resolve_bots_root, sync_bots_repo,
};
use winc_app::shell::{
    EventFlow, FrameMeta, HostContext, ShellAgentAction, ShellAgentSession, ShellExternalAction,
    ShellFactory, ShellFileOpenSource, ShellHost, ShellOptions, ShellSavedTab, ShellToolsView,
    ShellWake,
};
use winc_app::ui_kit::{TextField, Unit};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::CursorIcon;

use crate::draw::{
    BotEntry, BotMenuState, BotModalState, BotPanelState, DrawState, PendingWorktreeRemoval,
};
use crate::layout::{
    AdeLayout, BotPanelTab, DIFF_MAX_WIDTH, DIFF_MIN_WIDTH, DRAG_STRIP_HEIGHT, DragDivider,
    FocusTarget, HitRegion, HitTarget, MAX_PANE_RATIO, MIN_PANE_RATIO, MainView, NAV_MAX_WIDTH,
    NAV_MIN_WIDTH, RightPaneMode,
};


/// Outcome of the latest sync or scan that belongs to the current saved configuration.
mod shell;
pub use shell::WincAdeShell;
use shell::*;
