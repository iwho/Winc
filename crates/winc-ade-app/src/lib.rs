//! Winc ADE 桌面外壳实现。
//!
//! 阶段 I 将 `winc-ade-runtime` 的进程内运行时接入 `ShellHost`：启动时挂载独立
//! `ade-state.json` 并绑定 `ShellWake`，在 `on_wake` 中消费事件与刷新只读快照，
//! 退出时调用优雅关机落盘。

use cpui_render::{Frame, Rect};
use winc_ade_runtime::{RuntimeClient, RuntimeConfig, RuntimeEvent, RuntimeSnapshot, ade_state_path};
use winc_app::shell::{EventFlow, FrameMeta, HostContext, ShellFactory, ShellHost, ShellOptions, ShellWake};
use winit::event::WindowEvent;

/// ADE 默认顶部标题栏高度（逻辑像素）。
const TITLE_BAR_HEIGHT: f32 = 38.0;

/// ADE 默认窗口标题。
pub const APP_TITLE: &str = "Winc ADE";

/// ADE 独立的 Windows `AppUserModelID`。
pub const APP_USER_MODEL_ID: &str = "DEEIX.Winc.ADE";

/// ADE 独立的单实例锁与管道前缀。
pub const INSTANCE_NAME: &str = "winc-ade";

/// 构造 `winc-ade` 启动选项（与经典 `winc` 隔离进程身份与现场状态）。
#[must_use]
pub fn shell_options() -> ShellOptions {
    ShellOptions {
        title: APP_TITLE.to_owned(),
        app_id: Some(APP_USER_MODEL_ID.to_owned()),
        instance_name: Some(INSTANCE_NAME.to_owned()),
        skip_classic_restore: true,
    }
}

/// 构造挂载到 [`winc_app::run_with_shell`] 的外壳工厂。
pub fn shell_factory() -> ShellFactory {
    Box::new(|wake| Box::new(WincAdeShell::new(wake)))
}

/// ADE 主窗口外壳状态。
pub struct WincAdeShell {
    wake: ShellWake,
    runtime: RuntimeClient,
    snapshot: RuntimeSnapshot,
    last_palette: cpui_render::Color,
    last_sidebar: cpui_render::Color,
    last_border: cpui_render::Color,
}

impl WincAdeShell {
    /// 创建一个新的 ADE 实例，并启动进程内运行时。
    #[must_use]
    pub fn new(wake: ShellWake) -> Self {
        let wake_for_runtime = wake.clone();
        let config = RuntimeConfig {
            state_path: ade_state_path(),
        };
        let runtime = RuntimeClient::start_in_process(config, move || {
            wake_for_runtime.wake();
        });
        let snapshot = runtime.snapshot();
        Self {
            wake,
            runtime,
            snapshot,
            last_palette: cpui_render::Color::hex(0x1e1e1e),
            last_sidebar: cpui_render::Color::hex(0x181818),
            last_border: cpui_render::Color::hex(0x2d2d2d),
        }
    }

    /// 使用指定的运行时客户端构建外壳（便于注入自定义传输或测试客户端）。
    #[must_use]
    pub fn with_runtime(wake: ShellWake, runtime: RuntimeClient) -> Self {
        let snapshot = runtime.snapshot();
        Self {
            wake,
            runtime,
            snapshot,
            last_palette: cpui_render::Color::hex(0x1e1e1e),
            last_sidebar: cpui_render::Color::hex(0x181818),
            last_border: cpui_render::Color::hex(0x2d2d2d),
        }
    }

    /// 返回内部无界面运行时客户端是否已就绪。
    #[must_use]
    pub const fn runtime_ready(&self) -> bool {
        self.runtime.is_initialized()
    }

    /// 返回最近一次从运行时拉取的只读快照。
    #[must_use]
    pub const fn snapshot(&self) -> &RuntimeSnapshot {
        &self.snapshot
    }

    /// 触发一次异步唤醒（供后续交互层主动刷新使用）。
    pub fn request_wake(&self) {
        self.wake.wake();
    }

    /// 从运行时排空事件并刷新本地快照，返回是否需要重绘或转发提示消息。
    fn pump_runtime(&mut self) -> (bool, Vec<String>) {
        let events = self.runtime.drain_events();
        if events.is_empty() {
            return (false, Vec::new());
        }
        let mut redraw = false;
        let mut notices = Vec::new();
        for event in events {
            match event {
                RuntimeEvent::StateChanged
                | RuntimeEvent::WorktreesUpdated { .. }
                | RuntimeEvent::DiffReportUpdated(_)
                | RuntimeEvent::FileDiffUpdated(_) => {
                    redraw = true;
                }
                RuntimeEvent::WorktreeChecked { .. } | RuntimeEvent::Pong => {}
                RuntimeEvent::Error(err) => {
                    notices.push(err.to_string());
                    redraw = true;
                }
            }
        }
        if redraw {
            self.snapshot = self.runtime.snapshot();
        }
        (redraw, notices)
    }
}

impl ShellHost for WincAdeShell {
    fn on_resumed(&mut self, ctx: &mut HostContext<'_>) {
        self.last_palette = ctx.palette.editor_bg;
        self.last_sidebar = ctx.palette.sidebar_bg;
        self.last_border = ctx.palette.border;
        let (_redraw, notices) = self.pump_runtime();
        ctx.actions.notices.extend(notices);
        ctx.actions.request_redraw = true;
    }

    fn on_wake(&mut self, ctx: &mut HostContext<'_>) {
        let (redraw, notices) = self.pump_runtime();
        ctx.actions.notices.extend(notices);
        if redraw {
            ctx.actions.request_redraw = true;
        }
    }

    fn on_window_event(&mut self, _ctx: &mut HostContext<'_>, _event: &WindowEvent) -> EventFlow {
        // 阶段 I 不再无条件吞掉键盘事件，交还宿主保证系统快捷键、IME 与后续输入接缝正常。
        EventFlow::PassToHost
    }

    fn on_exit(&mut self) {
        self.runtime.shutdown();
    }

    fn frame_meta(&self, viewport: (f32, f32)) -> FrameMeta {
        let (w, h) = viewport;
        let nav_w = (w * 0.2).clamp(180.0, 260.0).min(w);
        let nav = Rect::new(0.0, 0.0, nav_w, h);
        let main = Rect::new(nav_w, 0.0, (w - nav_w).max(0.0), h);
        FrameMeta {
            base_rects: vec![(nav, self.last_sidebar), (main, self.last_palette)],
            caption_drag_rect: Some(Rect::new(0.0, 0.0, w, TITLE_BAR_HEIGHT)),
            caption_exclude_rects: Vec::new(),
            ime_cursor: None,
            cursor_icon: None,
        }
    }

    fn draw(&mut self, ctx: &mut HostContext<'_>, frame: &mut Frame<'_>, bounds: Rect) {
        self.last_palette = ctx.palette.editor_bg;
        self.last_sidebar = ctx.palette.sidebar_bg;
        self.last_border = ctx.palette.border;

        let nav_w = (bounds.w * 0.2).clamp(180.0, 260.0).min(bounds.w);
        let divider_x = bounds.x + nav_w;
        frame.rect(
            Rect::new(bounds.x, bounds.y + TITLE_BAR_HEIGHT, bounds.w, 1.0),
            ctx.palette.border,
        );
        frame.rect(
            Rect::new(divider_x, bounds.y + TITLE_BAR_HEIGHT, 1.0, (bounds.h - TITLE_BAR_HEIGHT).max(0.0)),
            ctx.palette.border,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_options_isolate_from_classic_winc() {
        let opts = shell_options();
        assert_eq!(opts.title, APP_TITLE);
        assert_eq!(opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
        assert_eq!(opts.instance_name.as_deref(), Some(INSTANCE_NAME));
        assert!(opts.skip_classic_restore);
    }
}
