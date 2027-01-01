//! 「关于」页：产品图标和它逐层出现的动画、链接、检查更新，以及复制版本信息。

use super::*;

/// 「关于」页「软件更新」一行的按钮，见 [`App::update_action`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateAction {
    /// 当前版本不检查更新：不显示按钮。
    None,
    /// 检查更新。
    Check,
    /// 正在检查：按钮变淡。
    Busy,
    /// 下载并安装找到的新版本。
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Install,
    /// 正在下载：按钮仍是「更新」，变淡，进度写在说明行。
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Downloading,
    /// 新版本已经准备好：重新启动。
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Restart,
    /// 下载或安装失败：重新下载。
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Retry,
}

impl UpdateAction {
    /// 更新状态为 `state` 时按钮做什么；`installs` 为真时应用能自己下载安装。
    pub(crate) fn of(state: &crate::winc::UpdateState, installs: bool) -> Self {
        use crate::winc::UpdateState;
        match state {
            UpdateState::Off => UpdateAction::None,
            UpdateState::Found(_) if installs => UpdateAction::Install,
            UpdateState::Downloading(..) if installs => UpdateAction::Downloading,
            UpdateState::Ready(_) if installs => UpdateAction::Restart,
            UpdateState::InstallFailed(_) if installs => UpdateAction::Retry,
            UpdateState::Checking | UpdateState::Downloading(..) | UpdateState::Ready(_) => {
                UpdateAction::Busy
            }
            _ => UpdateAction::Check,
        }
    }

    /// 按钮上的文字：与状态栏上的更新按钮相同。
    pub(crate) fn label(self) -> &'static str {
        match self {
            UpdateAction::None | UpdateAction::Check | UpdateAction::Busy => {
                t!("settings-check-now")
            }
            UpdateAction::Install | UpdateAction::Downloading => t!("workspace-status-update"),
            UpdateAction::Restart => t!("workspace-status-update-restart"),
            UpdateAction::Retry => t!("workspace-status-update-retry"),
        }
    }
}

/// Krabo 品牌图标（01 圆角代码双钳胶囊眼），直接复用打包源 `xtask/assets/krabo/icon.svg`。
const KRABO_ICON: &str = include_str!("../../../../../xtask/assets/krabo/icon.svg");

impl App {
    /// 返回边长 `size`（物理像素）的产品图标（RGBA），首次用到、缩放或品牌改变时从应用图标的
    /// SVG 渲染并留存。
    pub(crate) fn product_logo(&mut self, size: u32) -> &[u8] {
        let brand = self.about_brand();
        if self.settings.logo.as_ref().is_none_or(|&(s, _)| s != size)
            || self.settings.logo_brand != Some(brand)
        {
            let rgba = match brand {
                winc_layout::AboutBrand::Krabo => super::app_icon::render_svg(KRABO_ICON, size),
                winc_layout::AboutBrand::Winc => super::app_icon::render(self.app_icon(), size),
            };
            self.settings.logo = Some((size, rgba));
            self.settings.logo_brand = Some(brand);
        }
        self.settings.logo.as_ref().map_or(&[], |(_, rgba)| rgba)
    }

    /// 每帧绘制前调用：「关于」页刚显示出来时播放一次图标逐层出现的动画。
    ///
    /// 设置浮层出现期间画的是开头的快照，动画等浮层出现之后再开始；动态效果关闭或 Krabo
    /// 模式下不播放。
    pub(in crate::app) fn track_about_logo(&mut self) {
        if !self.settings.open {
            return;
        }
        let about = self.settings.selected.page() == winc_layout::SettingsPage::About
            && !self.settings_searching();
        if !about || self.about_brand() == winc_layout::AboutBrand::Krabo {
            self.settings.logo_played = false;
            self.motion.about_logo = None;
        } else if !std::mem::replace(&mut self.settings.logo_played, true) {
            let wait = match &self.settings.motion {
                Some((true, clock)) => super::animation::DIALOG_IN.mul_f32(1.0 - clock.linear()),
                _ => std::time::Duration::ZERO,
            };
            let total = wait + crate::app::setup::LOGO_BUILD;
            let delay = wait.as_secs_f32() / total.as_secs_f32();
            self.motion.about_logo = self.clock(total).map(|clock| (clock, delay));
        }
    }

    /// 返回「关于」页图标逐层出现的进度，0 到 1；没有在播放或 Krabo 模式下为 `None`。
    pub(crate) fn about_logo_build(&self) -> Option<f32> {
        if self.about_brand() == winc_layout::AboutBrand::Krabo {
            return None;
        }
        let (clock, delay) = self.motion.about_logo?;
        Some(((clock.linear() - delay) / (1.0 - delay)).clamp(0.0, 1.0))
    }

    /// 是否支持应用内更新：不支持时「关于」页只写明原因，不显示「检查更新」按钮。
    pub(crate) fn updates_supported(&self) -> bool {
        use crate::winc::UpdateState;
        !matches!(*self.link.shared.update_state.borrow(), UpdateState::Off)
    }

    /// 打开「关于」页的链接 `setting`：更新日志在阅读标签中打开，其余的在浏览器中打开，打不开
    /// 时在状态栏说明原因。
    pub(in crate::app) fn settings_open_link(&mut self, setting: Setting) {
        self.settings.selected = setting;
        if setting == Setting::ReleaseNotes {
            return self.settings_open_release_notes();
        }
        let url = match setting {
            Setting::PluginRequired(..) => self.plugin_required_url(setting),
            _ => winc_layout::about_link_for(self.about_brand(), setting),
        };
        let Some(url) = url else {
            return;
        };
        if let Err(e) = crate::system::open_url(&url) {
            self.notify(
                NoticeKind::Error,
                t!("settings-link-open-failed", error = e.to_string()),
            );
        }
    }

    /// 「关于」页「软件更新」一行的按钮现在做什么，见 [`UpdateAction`]。
    ///
    /// 找到新版本以后，应用能自己更新时（AppImage、Windows 的安装包）按钮接着下载安装、重新
    /// 启动，与状态栏上的更新按钮相同；由别处更新的安装（下载页、pacman、Scoop）仍是「检查
    /// 更新」，说明行写明从哪里更新。macOS 上更新在 Sparkle 的窗口里进行，按钮一直是检查更新。
    pub(crate) fn update_action(&self) -> UpdateAction {
        #[cfg(not(target_os = "macos"))]
        let installs = crate::updates::delivery() == Some(crate::updates::Delivery::Install);
        #[cfg(target_os = "macos")]
        let installs = false;
        UpdateAction::of(&self.link.shared.update_state.borrow(), installs)
    }

    /// 点击「关于」页「软件更新」一行的按钮，见 [`Self::update_action`]。
    pub(in crate::app) fn settings_check_updates(&mut self) {
        self.settings.selected = Setting::Updates;
        match self.update_action() {
            UpdateAction::None | UpdateAction::Busy | UpdateAction::Downloading => {}
            #[cfg(target_os = "macos")]
            _ => crate::macos::check_for_updates(true),
            #[cfg(not(target_os = "macos"))]
            UpdateAction::Check => crate::updates::check(),
            #[cfg(not(target_os = "macos"))]
            UpdateAction::Install | UpdateAction::Retry | UpdateAction::Restart => {
                self.update_now()
            }
        }
    }

    /// 取得找到的新版本（macOS 以外的平台；状态栏的更新按钮和「关于」页共用）：已经准备好时
    /// 重新启动，正在下载时不处理，否则开始下载安装。不由应用自己更新的安装改为打开下载页，
    /// Arch 包和 Scoop 装的提示用各自的命令更新。
    #[cfg(not(target_os = "macos"))]
    pub(in crate::app) fn update_now(&mut self) {
        use crate::updates::Delivery;
        use crate::winc::UpdateState;
        let state = self.link.shared.update_state.borrow().clone();
        match state {
            UpdateState::Ready(_) => {
                crate::updates::restart();
                self.request_quit();
            }
            UpdateState::Downloading(..) => {}
            _ => match crate::updates::delivery() {
                Some(Delivery::Download) => {
                    let page = crate::release_notes::downloads(winc_i18n::locale());
                    if let Err(e) = crate::system::open_url(page) {
                        self.notify(
                            NoticeKind::Error,
                            t!("preview-markdown-link-open-failed", error = e.to_string()),
                        );
                    }
                }
                Some(Delivery::Pacman) => self.flash(t!("workspace-status-update-pacman")),
                Some(Delivery::Scoop) => self.flash(t!("workspace-status-update-scoop")),
                _ => crate::updates::install(),
            },
        }
    }

    /// 把版本信息（[`crate::system::info::report_for`]：版本、架构和系统）复制到剪贴板，供问题反馈
    /// 使用，并在状态栏提示；`setting` 是「关于」页的版本号一行。
    pub(in crate::app) fn settings_copy_value(&mut self, setting: Setting) {
        self.settings.selected = setting;
        let report = crate::system::info::report_for(
            self.about_brand().product_name(),
            self.display_protocol(),
        );
        self.set_clipboard(report, false);
        self.flash(t!("settings-version-info-copied"));
    }

    /// 窗口所用的显示协议：Linux 上为 `Wayland` 或 `X11`，其他平台和没有窗口时为 `None`。
    fn display_protocol(&self) -> Option<&'static str> {
        #[cfg(target_os = "linux")]
        {
            use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
            let window = self.window.handle.as_ref()?;
            match window.display_handle().ok()?.as_raw() {
                RawDisplayHandle::Wayland(_) => Some("Wayland"),
                RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_) => Some("X11"),
                _ => None,
            }
        }
        #[cfg(not(target_os = "linux"))]
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_layout::AboutBrand;

    #[test]
    fn copy_version_info_uses_active_brand_and_real_version() {
        let mut classic = App::for_test(Editor::default(), Config::default());
        assert_eq!(classic.about_brand(), AboutBrand::Winc);
        classic.settings_copy_value(Setting::Version);
        let classic_text = classic.clipboard_text().unwrap_or_default();
        assert!(classic_text.starts_with(&format!("Winc {}", winc_version::VERSION)));

        let mut krabo = App::for_test(Editor::default(), Config::default());
        krabo.brand = AboutBrand::Krabo;
        assert_eq!(krabo.about_brand(), AboutBrand::Krabo);
        krabo.settings_copy_value(Setting::Version);
        let krabo_text = krabo.clipboard_text().unwrap_or_default();
        assert!(krabo_text.starts_with(&format!("Krabo {}", winc_version::VERSION)));
        assert!(!krabo_text.starts_with("Winc "));

        struct DummyShell;
        impl crate::shell::ShellHost for DummyShell {}

        let mut shelled = App::for_test(Editor::default(), Config::default());
        assert_eq!(shelled.about_brand(), AboutBrand::Winc);
        shelled.shell = Some(Box::new(DummyShell));
        assert_eq!(shelled.about_brand(), AboutBrand::Krabo);
        shelled.settings_copy_value(Setting::Version);
        let shelled_text = shelled.clipboard_text().unwrap_or_default();
        assert!(shelled_text.starts_with(&format!("Krabo {}", winc_version::VERSION)));
    }

    #[test]
    fn about_value_area_matches_active_brand_text_width() {
        let mut app = crate::app::snapshot::blank_app(false);
        app.open_settings_local(crate::winc::SettingsTarget::Page(
            winc_layout::SettingsPage::About,
        ));
        let layout = app.settings_layout();
        let classic_area = app
            .settings_value_area(&layout, Setting::Repository)
            .unwrap();

        app.brand = AboutBrand::Krabo;
        app.open_settings_local(crate::winc::SettingsTarget::Page(
            winc_layout::SettingsPage::About,
        ));
        let krabo_layout = app.settings_layout();
        let krabo_area = app
            .settings_value_area(&krabo_layout, Setting::Repository)
            .unwrap();
        assert!(krabo_layout.row(Setting::Community).is_none());
        assert!(krabo_layout.row(Setting::Discord).is_none());
        assert!(krabo_layout.row(Setting::Sponsor).is_none());
        assert!(krabo_layout.row(Setting::License).is_some());
        assert!(layout.row(Setting::Community).is_some());
        assert!(classic_area.w > 0.0 && krabo_area.w > 0.0);
        // `DEEIX-AI/Winc` 与 `iwho/krabo` 宽度不同，点击热区必须跟随品牌文本计算。
        assert_ne!(classic_area, krabo_area);
    }

    #[test]
    fn open_about_targets_about_page_even_when_settings_already_open() {
        let mut app = App::for_test(Editor::default(), Config::default());
        app.brand = AboutBrand::Krabo;
        app.open_settings_local(crate::winc::SettingsTarget::Page(
            winc_layout::SettingsPage::General,
        ));
        assert!(app.settings.open);
        assert_eq!(
            app.settings.selected.page(),
            winc_layout::SettingsPage::General
        );

        app.open_settings_target(crate::winc::SettingsTarget::Page(
            winc_layout::SettingsPage::About,
        ));
        assert!(app.settings.open);
        assert_eq!(
            app.settings.selected.page(),
            winc_layout::SettingsPage::About
        );
    }

    #[test]
    fn system_info_report_for_preserves_classic_default() {
        let classic = crate::system::info::report(None);
        let krabo = crate::system::info::report_for(winc_layout::KRABO_PRODUCT_NAME, None);
        assert!(classic.starts_with(&format!("Winc {}", winc_version::VERSION)));
        assert!(krabo.starts_with(&format!("Krabo {}", winc_version::VERSION)));
    }

    fn near_rgb(got: [u8; 3], want: [u8; 3]) -> bool {
        got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 6)
    }

    fn assert_krabo_icon_pixels(sample: impl Fn(f32, f32) -> [u8; 3], outer_bg: [u8; 3]) {
        let coral = [0xFD, 0x55, 0x41];
        let ink = [0x06, 0x0D, 0x30];
        assert!(
            near_rgb(sample(20.0, 20.0), outer_bg),
            "outer corner got {:?}, want {:?}",
            sample(20.0, 20.0),
            outer_bg
        );
        assert!(
            near_rgb(sample(512.0, 160.0), coral),
            "tile top got {:?}",
            sample(512.0, 160.0)
        );
        assert!(
            near_rgb(sample(512.0, 864.0), coral),
            "tile bottom got {:?}",
            sample(512.0, 864.0)
        );
        assert!(
            near_rgb(sample(181.0, 512.0), ink),
            "left bracket apex got {:?}",
            sample(181.0, 512.0)
        );
        assert!(
            near_rgb(sample(843.0, 512.0), ink),
            "right bracket apex got {:?}",
            sample(843.0, 512.0)
        );
        assert!(
            near_rgb(sample(440.5, 512.0), ink),
            "left capsule eye got {:?}",
            sample(440.5, 512.0)
        );
        assert!(
            near_rgb(sample(583.5, 512.0), ink),
            "right capsule eye got {:?}",
            sample(583.5, 512.0)
        );
        assert!(
            near_rgb(sample(512.0, 512.0), coral),
            "gap between eyes got {:?}",
            sample(512.0, 512.0)
        );
        assert!(
            near_rgb(sample(330.0, 512.0), coral),
            "gap beside left eye got {:?}",
            sample(330.0, 512.0)
        );
    }

    fn render_about_frame(app: &mut App) -> (u32, u32, Vec<u32>, cpui_render::Rect, cpui_render::Rect) {
        app.settings.motion = None;
        app.vim_sync();
        app.relayout();
        let layout = app.settings_layout();
        let row = layout.row(Setting::Version).expect("about product row").row;
        let logo = winc_layout::ProductParts::new(row).logo;
        let mut renderer = app.frame.renderer.take().expect("offscreen renderer");
        app.declare_base(&mut renderer);
        renderer.draw(|frame| crate::view::draw(app, frame));
        let snapshot = renderer.snapshot().expect("offscreen snapshot");
        let (width, height, pixels) = (snapshot.width, snapshot.height, snapshot.pixels.to_vec());
        app.frame.renderer = Some(renderer);
        (width, height, pixels, layout.card, logo)
    }

    #[test]
    fn krabo_about_logo_matches_icon_svg_and_isolates_classic_cache() {
        let mut app = App::for_test(Editor::default(), Config::default());
        let size = 128u32;

        // 经典模式使用配置的 AppIcon，并缓存结果。
        let classic = app.product_logo(size).to_vec();
        let expected_classic = super::app_icon::render(app.app_icon(), size);
        assert_eq!(classic, expected_classic);

        // 切换到 Krabo（含不同 AppIcon 设置）必须立即失效经典缓存并渲染 01 图标。
        app.brand = AboutBrand::Krabo;
        app.config.app_icon = Some(winc_config::AppIcon::Blue);
        let krabo = app.product_logo(size).to_vec();
        assert_eq!(krabo.len(), (size * size * 4) as usize);
        assert_ne!(krabo, classic);
        assert_ne!(krabo, super::app_icon::render(winc_config::AppIcon::Blue, size));
        // 外部圆角留白应为透明，内部几何与颜色匹配 xtask/assets/krabo/icon.svg。
        let alpha_at = |svg_x: f32, svg_y: f32| {
            let x = (svg_x * size as f32 / 1024.0).round() as usize;
            let y = (svg_y * size as f32 / 1024.0).round() as usize;
            krabo[(y * size as usize + x) * 4 + 3]
        };
        assert_eq!(alpha_at(20.0, 20.0), 0);
        assert_eq!(alpha_at(512.0, 160.0), 255);
        assert_krabo_icon_pixels(
            |svg_x, svg_y| {
                let x = (svg_x * size as f32 / 1024.0).round() as usize;
                let y = (svg_y * size as f32 / 1024.0).round() as usize;
                let i = (y * size as usize + x) * 4;
                [krabo[i], krabo[i + 1], krabo[i + 2]]
            },
            [0, 0, 0],
        );

        // 切回经典模式必须恢复经典图标。
        app.brand = AboutBrand::Winc;
        let restored = app.product_logo(size).to_vec();
        assert_eq!(restored, super::app_icon::render(winc_config::AppIcon::Blue, size));
    }

    #[test]
    fn about_page_draw_path_uses_krabo_logo_even_during_animation_and_preserves_classic() {
        let mid_clock = || {
            let duration = std::time::Duration::from_secs(1);
            (
                super::animation::Clock::stopped(duration, std::time::Duration::from_millis(500)),
                0.0,
            )
        };
        let px_at = |snap_w: u32, pixels: &[u32], logo: cpui_render::Rect, scale: f32, svg_x: f32, svg_y: f32| {
            let x = ((logo.x + logo.w * svg_x / 1024.0) * scale).round() as usize;
            let y = ((logo.y + logo.h * svg_y / 1024.0) * scale).round() as usize;
            let p = pixels[y * snap_w as usize + x];
            [
                ((p >> 16) & 0xFF) as u8,
                ((p >> 8) & 0xFF) as u8,
                (p & 0xFF) as u8,
            ]
        };
        let logo_pixels = |snap_w: u32, pixels: &[u32], logo: cpui_render::Rect, scale: f32| -> Vec<u8> {
            let x0 = (logo.x * scale).round() as usize;
            let y0 = (logo.y * scale).round() as usize;
            let w = (logo.w * scale).round() as usize;
            let h = (logo.h * scale).round() as usize;
            let mut out = Vec::with_capacity(w * h * 4);
            for y in y0..y0 + h {
                for x in x0..x0 + w {
                    let p = pixels[y * snap_w as usize + x];
                    out.extend_from_slice(&[
                        ((p >> 16) & 0xFF) as u8,
                        ((p >> 8) & 0xFF) as u8,
                        (p & 0xFF) as u8,
                        0xFF,
                    ]);
                }
            }
            out
        };

        // 1. Classic 模式保留逐层动画与 AppIcon 设置。
        let mut classic = crate::app::snapshot::blank_app(false);
        let scale = classic.frame.renderer.as_ref().unwrap().scale();
        classic.config.app_icon = Some(winc_config::AppIcon::GraphiteOrange);
        classic.open_settings_local(crate::winc::SettingsTarget::Page(
            winc_layout::SettingsPage::About,
        ));
        classic.motion.about_logo = Some(mid_clock());
        let build = classic.about_logo_build().expect("classic build progress");
        assert!((build - 0.5).abs() < 1e-3, "build={build}");
        let (cw, _, classic_anim_snap, _, classic_logo) = render_about_frame(&mut classic);
        let classic_anim = logo_pixels(cw, &classic_anim_snap, classic_logo, scale);
        classic.motion.about_logo = None;
        let (cw2, _, classic_static_snap, _, _) = render_about_frame(&mut classic);
        let classic_static = logo_pixels(cw2, &classic_static_snap, classic_logo, scale);
        assert_ne!(
            classic_anim, classic_static,
            "classic about page should keep layer-by-layer build animation"
        );

        // 2. Krabo 模式（含动画时钟强行置入 build < 1.0）均绘制 01 图标，绝不闪旧标。
        let mut krabo = crate::app::snapshot::blank_app(false);
        krabo.brand = AboutBrand::Krabo;
        krabo.config.app_icon = Some(winc_config::AppIcon::Blue);
        krabo.open_settings_local(crate::winc::SettingsTarget::Page(
            winc_layout::SettingsPage::About,
        ));
        krabo.motion.about_logo = Some(mid_clock());
        assert_eq!(krabo.about_logo_build(), None);
        let (kw, _, krabo_anim_snap, card, krabo_logo) = render_about_frame(&mut krabo);
        let krabo_anim = logo_pixels(kw, &krabo_anim_snap, krabo_logo, scale);

        krabo.track_about_logo();
        assert!(krabo.motion.about_logo.is_none());
        let (kw2, kh2, krabo_static_snap, _, _) = render_about_frame(&mut krabo);
        let krabo_static = logo_pixels(kw2, &krabo_static_snap, krabo_logo, scale);
        assert_eq!(krabo_anim, krabo_static);
        assert_ne!(krabo_static, classic_static);

        // 外部圆角留白应与卡片底色一致（取图标左侧 2 逻辑像素处作背景参考）。
        let outer_bg = px_at(kw2, &krabo_static_snap, krabo_logo, scale, -32.0, 512.0);
        assert_krabo_icon_pixels(
            |sx, sy| px_at(kw2, &krabo_static_snap, krabo_logo, scale, sx, sy),
            outer_bg,
        );

        // 3. Shell 模式（无显式 brand，独立设置窗口真实路径）同样绘制 Krabo 01 图标。
        struct DummyShell;
        impl crate::shell::ShellHost for DummyShell {}
        let mut shelled = crate::app::snapshot::blank_app(false);
        shelled.shell = Some(Box::new(DummyShell));
        shelled.window.settings_only = true;
        shelled.open_settings_local(crate::winc::SettingsTarget::Page(
            winc_layout::SettingsPage::About,
        ));
        shelled.motion.about_logo = Some(mid_clock());
        assert_eq!(shelled.about_logo_build(), None);
        let (sw, _, shelled_snap, _, shelled_logo) = render_about_frame(&mut shelled);
        assert_eq!(logo_pixels(sw, &shelled_snap, shelled_logo, scale), krabo_static);

        if let Some(out_path) = std::env::var_os("WINC_KRABO_ABOUT_PNG") {
            let x0 = (card.x * scale).round().max(0.0) as usize;
            let y0 = (card.y * scale).round().max(0.0) as usize;
            let w = (card.w * scale).round() as usize;
            let h = (card.h * scale).round() as usize;
            let mut rgba = Vec::with_capacity(w * h * 4);
            for y in y0..(y0 + h).min(kh2 as usize) {
                for x in x0..(x0 + w).min(kw2 as usize) {
                    let p = krabo_static_snap[y * kw2 as usize + x];
                    rgba.extend_from_slice(&[
                        ((p >> 16) & 0xFF) as u8,
                        ((p >> 8) & 0xFF) as u8,
                        (p & 0xFF) as u8,
                        0xFF,
                    ]);
                }
            }
            let png = winc_editor::paste::encode_png(w, h, &rgba).expect("encode about PNG");
            std::fs::write(out_path, png).expect("write about PNG");
        }
    }
}
