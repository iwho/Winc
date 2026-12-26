//! `winc` 的测试辅助：测试中没有事件循环，直接加入窗口、执行处理完一个事件后的那一步（见
//! `app/snapshot/windows.rs`）。

use super::*;

#[test]
fn project_window_shortcut_toggles_with_the_last_active() {
    let mut winc = Winc::new(None, None);
    let projects: Vec<_> = (0..3)
        .map(|index| {
            let path = std::env::temp_dir()
                .join(format!("winc-project-cycle-{}-{index}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            let mut editor = Editor::default();
            editor.open_folder(&path).unwrap();
            (
                winc.add_detached(App::for_test(editor, Default::default())),
                path,
            )
        })
        .collect();
    let (a, b, c) = (projects[0].0, projects[1].0, projects[2].0);
    let empty = winc.add_detached(App::for_test(Editor::default(), Default::default()));
    for key in [a, c, empty, b] {
        winc.activate(key);
    }
    for expected in [c, b, c, b] {
        winc.cycle_project_windows();
        assert_eq!(winc.active_key(), Some(expected));
        // AppKit sends a focus event after the programmatic switch.
        winc.activate(expected);
    }
    winc.activate(a);
    winc.cycle_project_windows();
    assert_eq!(winc.active_key(), Some(b));
    winc.cycle_project_windows();
    assert_eq!(winc.active_key(), Some(a));

    winc.windows.retain(|slot| slot.key != b);
    winc.cycle_project_windows();
    assert_eq!(winc.active_key(), Some(c));
    for (_, path) in projects {
        std::fs::remove_dir_all(path).unwrap();
    }
}

impl Winc {
    /// 加入一个窗口，返回分到的编号（测试没有事件循环，用不到代理）。
    pub(crate) fn add_detached(&mut self, app: App) -> WindowKey {
        let (key, _) = self.reserve();
        self.add(key, app);
        key
    }

    /// 编号为 `key` 的窗口。
    ///
    /// # Panics
    ///
    /// 没有这个窗口时 panic。
    pub(crate) fn app(&mut self, key: WindowKey) -> &mut App {
        self.by_key(key).expect("没有这个窗口")
    }

    /// 测试用：按加入顺序返回所有窗口的编号。
    pub(crate) fn keys(&self) -> Vec<WindowKey> {
        self.windows.iter().map(|slot| slot.key).collect()
    }

    /// 测试用：把当前窗口设为 `key`，与窗口获得焦点时相同。
    pub(crate) fn set_active(&mut self, key: WindowKey) {
        self.activate(key);
    }

    /// 测试用：跑一遍处理完事件后的那一步，返回窗口的请求和是否该结束事件循环。
    pub(crate) fn settle_for_test(&mut self) -> (Vec<Request>, bool) {
        self.settle()
    }

    /// 测试用：记下其他窗口开着的目录。
    pub(crate) fn remember_windows_for_test(&mut self) {
        self.remember_windows();
    }

    /// 测试用：查找应接收某个 Agent 通知的窗口。
    pub(crate) fn agent_notification_window_for_test(
        &self,
        source: Option<WindowKey>,
        notice: &crate::app::agent::AgentNotification,
    ) -> Option<WindowKey> {
        self.agent_notification_window(source, notice)
    }

    /// 测试用：取出各语言服务器进程的事件并交给各窗口，与唤醒事件到达后相同。
    #[cfg(unix)]
    pub(crate) fn poll_lsp_for_test(&mut self) {
        self.shared.lsp.borrow_mut().drain(None);
        self.deliver_lsp();
    }

    /// 测试用：是否有语言服务器进程在运行或进行关闭握手。
    #[cfg(unix)]
    pub(crate) fn lsp_running_for_test(&self) -> bool {
        self.shared.lsp.borrow().running()
    }
}
