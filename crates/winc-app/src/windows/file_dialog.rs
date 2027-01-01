//! 系统文件对话框的拥有者窗口与常驻 STA 线程。
//!
//! 对话框在常驻的后台 STA 线程上运行，拥有者是该线程的隐藏窗口：
//! - 拥有者属于其他线程时，系统会挂接两个线程的输入队列，导致界面线程的事件循环空转；
//! - 每次临时新建线程并调用 `CoUninitialize` 在 Windows 11 上遇到第三方 Shell 扩展时容易卡死在
//!   清理阶段，导致主窗口一直停留在 `WS_DISABLED` 无法拖动、滚动和点击。常驻 STA 线程在启动时
//!   初始化一次 COM 且不反复卸载，关闭对话框后可立即恢复主窗口。

// Win32 调用；主窗口的句柄只在界面线程使用，隐藏窗口在 STA 线程创建和销毁。
#![allow(unsafe_code)]

use std::num::NonZeroIsize;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock, mpsc};

use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumThreadWindows, GetWindowRect,
    IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, SetForegroundWindow, TranslateMessage,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use winit::raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle,
};

const EMPTY_RECT: RECT = RECT {
    left: 0,
    top: 0,
    right: 0,
    bottom: 0,
};

/// 一次只能为同一编辑窗口打开一个面板。直到界面线程收到结果才释放占位，
/// 即使期间主窗口被重建。线程号为 0 表示面板尚未显示或已结束。
#[derive(Default)]
pub struct FileDialog {
    thread: Option<Arc<AtomicU32>>,
}

fn hwnd(window: &impl HasWindowHandle) -> Option<HWND> {
    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get() as HWND)
}

impl FileDialog {
    /// 在 STA 线程上显示面板，交给它主窗口的屏幕位置，不跨线程传递可能失效的 HWND。
    /// 已受理时，取消或无法显示也会以 `None` 回送一次结果。
    pub fn show<T>(
        &mut self,
        window: Option<&impl HasWindowHandle>,
        choose: impl FnOnce(&DialogOwner) -> Option<T> + Send + 'static,
        done: impl FnOnce(Option<T>) + Send + 'static,
    ) -> bool {
        if self.thread.is_some() {
            self.raise();
            return false;
        }
        let Some(main) = window.and_then(hwnd) else {
            return false;
        };
        let mut rect = EMPTY_RECT;
        // SAFETY: 主窗口属于当前界面线程，rect 是可写的栈变量。
        if unsafe { GetWindowRect(main, &mut rect) } == 0 {
            return false;
        }
        let thread = Arc::new(AtomicU32::new(0));
        let active = Arc::clone(&thread);
        let queued = run_file_dialog(move || {
            // SAFETY: 只读取当前 STA 线程的编号。
            active.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let owner = DialogOwner::new(rect)?;
                choose(&owner)
            }));
            active.store(0, Ordering::Relaxed);
            done(result.unwrap_or(None));
        });
        if queued {
            self.thread = Some(thread);
            // SAFETY: 当前主窗口在调用期间有效；未受理的请求不改变它的状态。
            unsafe { EnableWindow(main, 0) };
        }
        queued
    }

    /// 重建主窗口时，已有的面板继续独占原来的编辑会话。
    pub fn attach(&self, window: &impl HasWindowHandle) {
        if self.thread.is_some()
            && let Some(main) = hwnd(window)
        {
            // SAFETY: 新主窗口在当前界面线程上创建，还未交给用户。
            unsafe { EnableWindow(main, 0) };
        }
    }

    /// 只在界面线程接收结果时恢复窗口。关闭的窗口不再有句柄。
    pub fn finish(&mut self, window: Option<&impl HasWindowHandle>) {
        if self.thread.take().is_some()
            && let Some(main) = window.and_then(hwnd)
        {
            // SAFETY: 只操作当前编辑会话仍持有的主窗口。
            unsafe {
                if IsWindowEnabled(main) == 0 {
                    EnableWindow(main, 1);
                }
                SetForegroundWindow(main);
            }
        }
    }

    /// 主窗口被激活时，把面板切到前台。
    pub fn raise(&self) {
        if let Some(active) = &self.thread {
            let thread = active.load(Ordering::Relaxed);
            if thread != 0 {
                // SAFETY: 回调只读取窗口句柄，不保存。
                unsafe { EnumThreadWindows(thread, Some(raise_visible), 0) };
            }
        }
    }
}

/// 在常驻的后台 STA 线程上执行文件对话框任务。
///
/// 线程启动时初始化一次 COM 且不反复 `CoUninitialize`，避免 `rfd` 内部配对调用在关闭弹窗后触发
/// 第三方 Shell 扩展卸载卡死。
fn run_file_dialog(task: impl FnOnce() + Send + 'static) -> bool {
    type Job = Box<dyn FnOnce() + Send>;
    static WORKER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let tx = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let _ = std::thread::Builder::new()
            .name("winc-file-dialog".into())
            .spawn(move || {
                // SAFETY: 本线程专用 STA，持有基础引用计数 1，进程退出前不反初始化。
                let _ = unsafe {
                    CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
                };
                while let Ok(job) = rx.recv() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    drain_thread_messages();
                }
            });
        tx
    });
    tx.send(Box::new(task)).is_ok()
}

/// 清空当前 STA 线程残留的窗口消息，避免上一次对话框遗留的消息堆积。
fn drain_thread_messages() {
    // SAFETY: `MSG` 全零有效，仅清空当前线程的消息队列。
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 与主窗口重合的隐藏窗口，只在 STA 线程上用作对话框的拥有者。
pub struct DialogOwner(NonZeroIsize);

impl DialogOwner {
    fn new(rect: RECT) -> Option<Self> {
        // SAFETY: 窗口类使用系统内置的 STATIC，位置取自主窗口的快照。
        let owner = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows_sys::w!("STATIC"),
                null(),
                WS_POPUP,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        NonZeroIsize::new(owner as isize).map(Self)
    }
}

impl Drop for DialogOwner {
    fn drop(&mut self) {
        // SAFETY: `owner` 由本线程创建且只销毁一次。
        unsafe {
            DestroyWindow(self.0.get() as HWND);
        }
    }
}

impl HasWindowHandle for DialogOwner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
        // SAFETY: 隐藏窗口在 `self` 释放之前一直存在。
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for DialogOwner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

/// 把第一个可见的窗口（对话框）切到前台并停止枚举。
unsafe extern "system" fn raise_visible(hwnd: HWND, _: LPARAM) -> BOOL {
    // SAFETY: `hwnd` 由系统在枚举时传入，枚举期间有效。
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        SetForegroundWindow(hwnd);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recreated_window_waits_for_the_original_dialog_result() {
        let mut dialog = FileDialog::default();
        let main = DialogOwner::new(EMPTY_RECT).unwrap();
        let (tx, rx) = mpsc::channel();
        assert!(dialog.show(Some(&main), |_| Some(42), move |v| tx.send(v).unwrap()));
        drop(main);
        let replacement = DialogOwner::new(EMPTY_RECT).unwrap();
        dialog.attach(&replacement);
        // 即使 STA 已经结束，结果还在界面线程的队列中时也不能插入第二个面板。
        assert_eq!(rx.recv().unwrap(), Some(42));
        assert!(!dialog.show(Some(&replacement), |_| Some(0), |_| {}));
        let main = hwnd(&replacement).unwrap();
        // SAFETY: replacement 在本次测试内持有这个窗口。
        assert_eq!(unsafe { IsWindowEnabled(main) }, 0);
        dialog.finish(Some(&replacement));
        // SAFETY: 同上。
        assert_ne!(unsafe { IsWindowEnabled(main) }, 0);
    }
}
