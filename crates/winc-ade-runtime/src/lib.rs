//! Winc ADE 的无界面运行时层。
//!
//! 本 crate 严格保持 UI 无关（不依赖 `winit`、`cpui-render`、`winc-app` 或 `winc-theme`），
//! 对外通过命令/事件契约解耦界面线程与后台调度，Phase 1 在进程内运行，并预留后续拆分为
//! 独立守护进程（`winc-aded`）的接缝。

/// 运行时向界面发送的统一事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeEvent {
    /// 运行时状态已更新，界面应拉取最新快照并重绘。
    StateChanged,
}

/// 界面向运行时投递的命令（Phase 1 起逐步补齐会话、Worktree、收件箱与审阅操作）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCommand {
    /// 空操作占位，用于验证命令通道链路。
    Ping,
}

/// 最小运行时客户端骨架。
#[derive(Debug, Default)]
pub struct RuntimeClient {
    initialized: bool,
}

impl RuntimeClient {
    /// 创建一个尚未启动后台任务的运行时客户端实例。
    #[must_use]
    pub fn new() -> Self {
        Self { initialized: true }
    }

    /// 返回客户端是否已初始化。
    #[must_use]
    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_client_initializes() {
        let client = RuntimeClient::new();
        assert!(client.is_initialized());
    }
}
