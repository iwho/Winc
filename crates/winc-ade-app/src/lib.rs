//! Winc ADE 桌面外壳实现。
//!
//! Phase 0 仅提供最小可启动骨架：验证独立 `AppUserModelID`、单实例锁隔离、
//! `ShellHost` 生命周期、`FrameMeta` 上报、`ShellWake` 唤醒与基础主题底色渲染。

use cpui_render::{Frame, Rect};
use winc_ade_runtime::RuntimeClient;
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
    last_palette: cpui_render::Color,
    last_sidebar: cpui_render::Color,
    last_border: cpui_render::Color,
}

impl WincAdeShell {
    /// 创建一个新的 Phase 0 空壳 ADE 实例。
    #[must_use]
    pub fn new(wake: ShellWake) -> Self {
        Self {
            wake,
            runtime: RuntimeClient::new(),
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

    /// 触发一次异步唤醒（供后续运行时事件泵接入）。
    pub fn request_wake(&self) {
        self.wake.wake();
    }
}

impl ShellHost for WincAdeShell {
    fn on_resumed(&mut self, ctx: &mut HostContext<'_>) {
        self.last_palette = ctx.palette.editor_bg;
        self.last_sidebar = ctx.palette.sidebar_bg;
        self.last_border = ctx.palette.border;
        ctx.actions.request_redraw = true;
    }

    fn on_wake(&mut self, ctx: &mut HostContext<'_>) {
        ctx.actions.request_redraw = true;
    }

    fn on_window_event(&mut self, _ctx: &mut HostContext<'_>, event: &WindowEvent) -> EventFlow {
        match event {
            WindowEvent::KeyboardInput { .. } => EventFlow::Handled,
            _ => EventFlow::PassToHost,
        }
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
