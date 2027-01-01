//! 供独立 ADE 外壳复用的薄 UI 基础导出层。
//!
//! 仅 re-export 无状态绘制组件与基础编辑内核（图标绘制、文本编辑核），
//! 避免在 `winc-ade-app` 中复制实现。

use std::cell::RefCell;
use std::collections::HashMap;

use cpui_render::{Color, Frame, Rect};
use winc_theme::{Palette, RADIUS_ROW};

pub use crate::field::{FieldView, TextField, Unit};

const CLIENT_ICON_CODEX: &str = include_str!("../assets/agent-icons/codex.svg");
const CLIENT_ICON_CLAUDE: &str = include_str!("../assets/agent-icons/claude.svg");
const CLIENT_ICON_ANTIGRAVITY: &str = include_str!("../assets/agent-icons/antigravity.svg");
const CLIENT_ICON_OPENCODE: &str = include_str!("../assets/agent-icons/opencode.svg");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ClientIconKey {
    Codex,
    Claude,
    Antigravity,
    OpenCode,
}

impl ClientIconKey {
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            "antigravity" => Some(Self::Antigravity),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    fn svg(self) -> &'static str {
        match self {
            Self::Codex => CLIENT_ICON_CODEX,
            Self::Claude => CLIENT_ICON_CLAUDE,
            Self::Antigravity => CLIENT_ICON_ANTIGRAVITY,
            Self::OpenCode => CLIENT_ICON_OPENCODE,
        }
    }

    fn monochrome(self) -> bool {
        matches!(self, Self::Codex | Self::OpenCode)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SvgIconCacheKey {
    Client(ClientIconKey),
    Custom(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ClientIconCacheKey {
    icon: SvgIconCacheKey,
    px: u32,
    rgb: u32,
}

thread_local! {
    static CLIENT_ICON_CACHE: RefCell<HashMap<ClientIconCacheKey, Vec<u8>>> =
        RefCell::new(HashMap::new());
}

fn color_rgb(color: Color) -> u32 {
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (ch(color.r) << 16) | (ch(color.g) << 8) | ch(color.b)
}

fn rasterize_svg(raw: &str, monochrome: bool, px: u32, rgb: u32) -> Vec<u8> {
    let owned;
    let source = if monochrome {
        let hex = format!("#{rgb:06X}");
        owned = raw.replace("currentColor", &hex);
        owned.as_str()
    } else {
        raw
    };
    winc_preview::svg::load(source, None, None)
        .map(|picture| picture.render(px, px).rgba)
        .unwrap_or_default()
}

fn rasterize_client_icon(icon: ClientIconKey, px: u32, rgb: u32) -> Vec<u8> {
    rasterize_svg(icon.svg(), icon.monochrome(), px, rgb)
}

/// 在 `(cx, cy)` 居中绘制官方 Agent 客户端图标（边长 `size` 逻辑像素）。
///
/// 使用 `winc_preview::svg` 按当前屏幕 DPI 缩放光栅化并缓存；Codex 与 `OpenCode`
/// 会按 `color` 着色，Claude 与 Antigravity 保留官方品牌色与渐变。
pub fn draw_client_icon(
    frame: &mut Frame<'_>,
    backend_key: &str,
    (cx, cy): (f32, f32),
    size: f32,
    color: Color,
    clip: Rect,
) {
    let Some(icon) = ClientIconKey::from_key(backend_key) else {
        return;
    };
    if size <= 0.0 {
        return;
    }
    let scale = frame.scale().max(1.0);
    let px = (size * scale).round().clamp(1.0, 128.0) as u32;
    let rgb = if icon.monochrome() {
        color_rgb(color)
    } else {
        0
    };
    let key = ClientIconCacheKey {
        icon: SvgIconCacheKey::Client(icon),
        px,
        rgb,
    };
    let rect = Rect::new(cx - size * 0.5, cy - size * 0.5, size, size);
    CLIENT_ICON_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > 128 {
            cache.clear();
        }
        let rgba = cache
            .entry(key)
            .or_insert_with(|| rasterize_client_icon(icon, px, rgb));
        if rgba.len() == px as usize * px as usize * 4 {
            frame.pixels_scaled(rect, px, px, rgba, clip);
        }
    });
}

/// 在 `(cx, cy)` 居中绘制按 `color` 着色的单色 SVG 图标（将 `currentColor` 替换为指定颜色并按 DPI 缓存）。
pub fn draw_mono_svg_icon(
    frame: &mut Frame<'_>,
    id: &'static str,
    svg: &str,
    (cx, cy): (f32, f32),
    size: f32,
    color: Color,
    clip: Rect,
) {
    if size <= 0.0 {
        return;
    }
    let scale = frame.scale().max(1.0);
    let px = (size * scale).round().clamp(1.0, 128.0) as u32;
    let rgb = color_rgb(color);
    let key = ClientIconCacheKey {
        icon: SvgIconCacheKey::Custom(id),
        px,
        rgb,
    };
    let rect = Rect::new(cx - size * 0.5, cy - size * 0.5, size, size);
    CLIENT_ICON_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > 128 {
            cache.clear();
        }
        let rgba = cache
            .entry(key)
            .or_insert_with(|| rasterize_svg(svg, true, px, rgb));
        if rgba.len() == px as usize * px as usize * 4 {
            frame.pixels_scaled(rect, px, px, rgba, clip);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_client_svgs_rasterize_with_visible_pixels() {
        for key in ["codex", "claude", "antigravity", "opencode"] {
            let icon = ClientIconKey::from_key(key).expect("known client icon");
            let rgba = rasterize_client_icon(icon, 24, 0xE6E8EC);
            assert_eq!(rgba.len(), 24 * 24 * 4, "{key} rgba length");
            let pixels = rgba.as_chunks::<4>().0;
            let visible = pixels.iter().filter(|px| px[3] > 0).count();
            assert!(
                visible > 20,
                "{key} should have visible pixels, got {visible}"
            );
            if key == "antigravity" {
                let has_warm = pixels
                    .iter()
                    .any(|px| px[3] > 180 && px[0] > 200 && px[2] < 140);
                let has_blue = pixels
                    .iter()
                    .any(|px| px[3] > 180 && px[2] > 180 && px[0] < 120);
                assert!(has_warm, "antigravity icon should contain warm peak tones");
                assert!(has_blue, "antigravity icon should contain blue arch tones");
            }
        }
    }
}

/// 供独立外壳复用的无状态线性图标绘制函数。
pub mod icons {
    pub use crate::icons::{
        Direction, add_folder, bell, branch_small, check, chevron, close, code, codex, collapse,
        done, folder_small, gear, globe, history, magnifier, panel, play, plus, refresh,
        shield_plus, sparkle, spin_turn, spinner, status_lock, stop, swap, sync, terminal,
        worktree_small,
    };
}

/// 复用经典 Winc 按钮底色绘制：按下时使用 `selected_inactive`，悬停时叠加 `hover`。
pub fn draw_winc_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    clip: Rect,
    hovered: bool,
    on: bool,
) {
    if on {
        frame.rect_clipped(rect, RADIUS_ROW, p.selected_inactive, clip);
    }
    if hovered {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }
}

/// 复用经典 Winc 卡片表面绘制：1px 圆角外描边 + 内填充。
pub fn draw_winc_surface(
    frame: &mut Frame<'_>,
    rect: Rect,
    fill: Color,
    edge: Color,
    radius: f32,
    clip: Rect,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    frame.rect_clipped(rect, radius, edge, clip);
    frame.rect_clipped(rect.inset(1.0, 1.0), fill_radius(radius), fill, clip);
}

fn fill_radius(radius: f32) -> f32 {
    (radius - 1.0).max(0.0)
}
