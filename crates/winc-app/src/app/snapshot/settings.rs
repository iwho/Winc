//! 设置浮层的测试：模态行为、键盘遍历、快捷键打开、分类列表的滚动、窗口位置的记录，以及开始页的
//! 首次设置。

// 格式化设置页的测试用 sh 脚本冒充格式化工具。
mod appearance;
mod plugins;
mod transfer;

use super::*;

#[test]
fn agent_module_settings_appear_on_modules_page_and_update_config() {
    let mut app = blank_app(false);
    let all = Setting::all(&crate::layout::Listed::default(), app.settings_modules());
    assert!(all.contains(&Setting::AgentShowPet));
    assert!(all.contains(&Setting::AgentUserMessagePreviewLines));
    assert_eq!(Setting::AgentShowPet.page(), SettingsPage::Modules);
    assert_eq!(
        Setting::AgentUserMessagePreviewLines.page(),
        SettingsPage::Modules
    );

    assert!(app.agent_pet_enabled());
    app.settings_toggle(Setting::AgentShowPet);
    assert_eq!(app.config.agent_show_pet, Some(false));
    assert!(!app.agent_pet_enabled());

    assert_eq!(
        app.setting_value(Setting::AgentUserMessagePreviewLines),
        ("5".to_owned(), false, false)
    );
    app.settings.selected = Setting::AgentUserMessagePreviewLines;
    app.settings_step(true);
    assert_eq!(app.config.agent_user_message_preview_lines, Some(6));
}
