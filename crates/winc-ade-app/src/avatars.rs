//! Bot 预设单色矢量头像定义（Lucide 风格几何线性 SVG，`currentColor` 自动适配深浅主题对比色）。

/// 单个 Bot 预设头像元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotAvatarPreset {
    /// 持久化使用的稳定标识键。
    pub key: &'static str,
    /// 内联 24×24 单色 SVG 源码（使用 `currentColor` 作为描边/填充色）。
    pub svg: &'static str,
}

/// 内置基础 Bot 头像预设列表（顺序与弹窗选择器一致）。
pub const BOT_AVATARS: [BotAvatarPreset; 10] = [
    BotAvatarPreset {
        key: "bot",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 8V4H8"/><rect width="16" height="12" x="4" y="8" rx="2"/><path d="M2 14h2"/><path d="M20 14h2"/><path d="M15 13v2"/><path d="M9 13v2"/></svg>"#,
    },
    BotAvatarPreset {
        key: "sparkles",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3z"/><path d="M19 3v4"/><path d="M21 5h-4"/><path d="M5 17v4"/><path d="M7 19H3"/></svg>"#,
    },
    BotAvatarPreset {
        key: "terminal",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" x2="20" y1="19" y2="19"/></svg>"#,
    },
    BotAvatarPreset {
        key: "book",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H20v20H6.5a2.5 2.5 0 0 1 0-5H20"/></svg>"#,
    },
    BotAvatarPreset {
        key: "compass",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><polygon points="16.24 7.76 14.12 14.12 7.76 16.24 9.88 9.88 16.24 7.76"/></svg>"#,
    },
    BotAvatarPreset {
        key: "wrench",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/></svg>"#,
    },
    BotAvatarPreset {
        key: "shield",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/></svg>"#,
    },
    BotAvatarPreset {
        key: "bolt",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>"#,
    },
    BotAvatarPreset {
        key: "chat",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7.9 20A9 9 0 1 0 4 16.1L2 22Z"/></svg>"#,
    },
    BotAvatarPreset {
        key: "star",
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"#,
    },
];

/// 按稳定键查找内置 Bot 预设头像。
#[must_use]
pub fn find_bot_avatar(key: &str) -> Option<&'static BotAvatarPreset> {
    BOT_AVATARS.iter().find(|item| item.key == key)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn presets_have_unique_keys_and_current_color_svg() {
        let mut keys = BTreeSet::new();
        for preset in BOT_AVATARS {
            assert!(
                keys.insert(preset.key),
                "duplicate avatar key {}",
                preset.key
            );
            assert!(preset.svg.contains("<svg"), "{} missing <svg", preset.key);
            assert!(
                preset.svg.contains("currentColor"),
                "{} missing currentColor",
                preset.key
            );
            assert!(find_bot_avatar(preset.key).is_some());
        }
    }
}
