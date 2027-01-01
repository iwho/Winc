//! 插件请求的系统打开面板（`winc/chooseFile`）：可以多选，只能选文件，选完或取消后经事件循环
//! 回到 [`App::code_files_picked`]。

use super::*;
use crate::app::plugins::code::FilesAsk;

impl App {
    /// 弹出系统的打开面板让用户为插件选文件，返回是否弹出了面板。
    ///
    /// macOS 和 Windows 使用系统面板，其他 Unix 平台使用 XDG 桌面门户。
    pub(in crate::app) fn pick_files(&mut self, ask: FilesAsk) -> bool {
        let Some(proxy) = self.link.proxy.clone() else {
            return false;
        };
        let extensions: Vec<&str> = ask.extensions.iter().map(String::as_str).collect();

        #[cfg(target_os = "macos")]
        {
            use crate::macos::{Panel, show_panel_many};

            let Some(window) = self.window.handle.clone() else {
                return false;
            };
            let panel = Panel::Files {
                message: &ask.title,
                types: &extensions,
                multiple: ask.multiple,
            };
            let sent = ask.clone();
            let shown = show_panel_many(&window, panel, move |paths| {
                let event = UserEvent::PluginFiles(Box::new(sent.clone()), Ok(paths));
                let _ = proxy.send_event(event);
            });
            self.dialog_shown(shown)
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use crate::portal::{Choose, ParentWindow};

            if self.window.file_dialog.is_some() {
                return false;
            }
            let filter = (!extensions.is_empty())
                .then_some((t!("settings-plugin-input-filter"), extensions.as_slice()));
            let choose = Choose::Open {
                directory: false,
                dir: None,
                types: filter,
            };
            let title = match ask.title.as_str() {
                "" => t!("settings-plugin-input-choose-file").to_owned(),
                title => title.to_owned(),
            };
            let (parent_handle, guard) = ParentWindow::prepare(self.window.handle.as_deref());
            self.window.file_dialog = Some(guard);
            let (multiple, sent) = (ask.multiple, ask.clone());
            crate::portal::choose_many(choose, multiple, &title, parent_handle, move |result| {
                let event = UserEvent::PluginFiles(Box::new(sent), result);
                let _ = proxy.send_event(event);
            });
            true
        }

        #[cfg(windows)]
        {
            let title = match ask.title.as_str() {
                "" => t!("settings-plugin-input-choose-file").to_owned(),
                title => title.to_owned(),
            };
            let mut dialog = rfd::FileDialog::new().set_title(title);
            if !extensions.is_empty() {
                dialog = dialog.add_filter(t!("settings-plugin-input-filter"), &extensions);
            }
            let multiple = ask.multiple;
            self.window.file_dialog.show(
                self.window.handle.as_deref(),
                move |owner| {
                    let dialog = dialog.set_parent(owner);
                    if multiple {
                        dialog.pick_files()
                    } else {
                        dialog.pick_file().map(|path| vec![path])
                    }
                },
                move |paths| {
                    let event =
                        UserEvent::PluginFiles(Box::new(ask), Ok(paths.unwrap_or_default()));
                    let _ = proxy.send_event(event);
                },
            )
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = (proxy, extensions);
            false
        }
    }
}
