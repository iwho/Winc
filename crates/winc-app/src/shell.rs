//! 可替换主工作区外壳的薄门面接口。
//!
//! 经典编辑器仍通过 [`crate::run`] 启动；独立 ADE 外壳通过 [`crate::run_with_shell`]
//! 挂载实现了 [`ShellHost`] 的实例，复用 `winc-app` 的事件循环、窗口、OS 集成、无边框
//! 窗口控制按钮、IME 与独立基础设置窗口。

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

/// 宿主对外壳事件消费结果的判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventFlow {
    /// 外壳已处理，宿主不再重复响应。
    Handled,
    /// 交还宿主默认路径（如窗口关闭、IME、DPI 缩放等）。
    PassToHost,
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
}

/// 外壳在事件或绘制期间请求宿主代办的轻量动作（在回调结束后由 `App` 统一执行）。
#[derive(Debug, Default)]
pub struct HostActions {
    /// 是否请求下一帧重绘。
    pub request_redraw: bool,
    /// 是否请求打开独立基础设置窗口（字体、主题、快捷键）。
    pub open_settings: bool,
    /// 请求宿主展示的轻量通知消息。
    pub notices: Vec<String>,
}

/// 宿主向外壳开放的最小能力集合（借用自 `App` 的独立字段，无重叠 `&mut App`）。
pub struct HostContext<'a> {
    /// 当前窗口逻辑像素尺寸（宽高）。
    pub viewport: (f32, f32),
    /// 系统缩放因子。
    pub scale_factor: f64,
    /// 当前主题调色板引用。
    pub palette: &'a winc_theme::Palette,
    /// 回调结束后由宿主执行的轻量动作集合。
    pub actions: &'a mut HostActions,
}

/// 反转控制外壳协议。
pub trait ShellHost {
    /// 窗口首次就绪后的回调。
    fn on_resumed(&mut self, _ctx: &mut HostContext<'_>) {}
    /// 消费 [`crate::app::UserEvent::ShellWake`] 对应的异步事件批次。
    fn on_wake(&mut self, _ctx: &mut HostContext<'_>) {}
    /// 拦截并处理窗口输入事件。
    fn on_window_event(&mut self, _ctx: &mut HostContext<'_>, _event: &WindowEvent) -> EventFlow {
        EventFlow::PassToHost
    }
    /// 返回当前帧的底色矩形、拖动区、IME 光标与鼠标指针形状。
    fn frame_meta(&self, _viewport: (f32, f32)) -> FrameMeta {
        FrameMeta::default()
    }
    /// 在宿主清屏/底色声明后绘制外壳主内容区；平台窗口按钮与 Linux 边框仍由宿主绘制。
    fn draw(&mut self, _ctx: &mut HostContext<'_>, _frame: &mut Frame<'_>, _bounds: Rect) {}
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

    /// 发送 [`crate::app::UserEvent::ShellWake`]，唤醒界面线程调用 [`ShellHost::on_wake`]。
    pub fn wake(&self) {
        let _ = self.proxy.send_event(crate::app::UserEvent::ShellWake);
    }
}
