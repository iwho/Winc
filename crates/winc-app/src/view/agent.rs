//! Paints the Codex panel with the existing renderer and multiline input field.

mod command;
mod composer;
mod diff;
mod header;
mod icon;
mod interactions;
mod markdown;
mod overlays;
mod p0;
mod pet;
mod plan;
mod status;
mod transcript;
mod workspaces;

pub(crate) use command::strip_ansi;
pub(in crate::view) use icon::draw_agent_mark;

use composer::draw_composer;
use header::{draw_caption, draw_session_header};
use interactions::{draw_approval, draw_elicitation};
use overlays::{draw_client_picker, draw_permissions, draw_workspace_prompt, draw_worktrees};
use status::{draw_session_usage, draw_status, draw_usage_popover};
use transcript::draw_chat;
use workspaces::{draw_session_tabs, draw_workspace_tabs};

use std::time::Instant;

use unicode_segmentation::UnicodeSegmentation;
use winc_agent::{
    ApprovalDecision, ApprovalKind, Backend, ElicitationFieldKind, ItemKind, PermissionMode,
};

use crate::app::Focus;
use crate::app::agent::{
    Card, Connection, CopiedTarget, Hit, Link, Panel, StallReason, Tab, TextHit, TextPoint,
    TextSelection,
};
use winc_layout::wrap_text;

use super::*;

const ROW: f32 = 20.0;
const CARD_PAD: f32 = TAB_INSET;
const USER_MESSAGE_PAD_X: f32 = CARD_PAD + 5.0;
const CARD_GAP: f32 = SIDEBAR_GAP;
const CONTENT_TOP: f32 = SIDEBAR_LIST_GAP;
const USER_MESSAGE_PAD_Y: f32 = SIDEBAR_GAP;
const MESSAGE_FOOTER: f32 = 16.0;
const STATUS_TOP_GAP: f32 = SIDEBAR_GAP + SIDEBAR_LIST_GAP;
const STATUS_PAD_Y: f32 = 6.0;
const RUNNING_SPIN_SCALE: f32 = 0.5;
const FOLLOW_RESPONSE_SECS: f32 = 0.075;
const FOLLOW_MAX_SPEED: f32 = 720.0;
const FOLLOW_MAX_CARDS_GAP: usize = 16;
// Execution-process stepped (hysteresis) scrolling keeps lines still while reading.
const PROCESS_STEP_FRACTION: f32 = 0.28;
const PROCESS_STEP_MIN: f32 = 80.0;
const PROCESS_STEP_MAX: f32 = 180.0;
const PROCESS_FOLLOW_RESPONSE_SECS: f32 = 0.16;
const PROCESS_FOLLOW_MAX_SPEED: f32 = 420.0;
const PROCESS_STEP_IDLE_SECS: std::time::Duration = std::time::Duration::from_millis(450);
const READING_ANSWER_FADE_DEPTH: f32 = 0.40;
const STREAM_FADE_CHARS: usize = 28;

/// 流式文字末端的透明度渐变；只保存总字符数和当前强度，不保存每个字符的时间或颜色。
#[derive(Clone, Copy)]
pub(super) struct StreamFade {
    total_chars: usize,
    strength: f32,
}

impl StreamFade {
    fn alpha(self, index: usize) -> f32 {
        let start = self.total_chars.saturating_sub(STREAM_FADE_CHARS);
        if index < start {
            return 1.0;
        }
        let t = (index - start + 1) as f32 / STREAM_FADE_CHARS as f32;
        let t = t.clamp(0.0, 1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        1.0 - 0.65 * eased * self.strength
    }
}

fn stream_fade(app: &App, card: &Card, total_chars: usize) -> Option<StreamFade> {
    if !app.animations_on() || card.done || card.item.kind == ItemKind::User {
        return None;
    }
    // 停笔后渐变随时间淡出，最后完全展开；出过字但已经定格的卡片不再压暗尾巴。
    let strength = card.stream_fade_strength(std::time::Instant::now())?;
    (strength > 0.0).then_some(StreamFade {
        total_chars,
        strength,
    })
}

/// Returns the status-bar entry tooltip for the Agent sidebar button.
pub(in crate::view) fn entry_tooltip(app: &App) -> Option<(Rect, String)> {
    let rect = app
        .hits
        .status
        .iter()
        .find(|(_, i)| *i == crate::app::StatusItem::Agent)?
        .0;
    let open = app.agent.as_ref().is_some_and(|panel| panel.shown);
    let label = if open {
        t!("agent-toggle-close").to_owned()
    } else {
        t!("agent-toggle-open").to_owned()
    };
    Some((
        rect,
        winc_layout::with_key(&label, Some(winc_keymap::Action::ToggleAgent)),
    ))
}

fn draw_find_bar(app: &App, frame: &mut Frame<'_>, panel: &mut Panel, bar: Rect) {
    let p = app.palette.clone();
    surface(frame, bar, p.popup_bg, p.border, RADIUS_ROW, bar);
    let matches = panel.find_matches();
    let total = matches.len();
    if total > 0 && panel.find_current >= total {
        panel.find_current = 0;
    }
    let btn_w = 22.0;
    let close_r = Rect::new(bar.right() - btn_w - 3.0, bar.y + 3.0, btn_w, bar.h - 6.0);
    let next_r = Rect::new(close_r.x - btn_w - 2.0, close_r.y, btn_w, close_r.h);
    let prev_r = Rect::new(next_r.x - btn_w - 2.0, close_r.y, btn_w, close_r.h);
    let count_label = if panel.find_query.trim().is_empty() {
        String::new()
    } else if total == 0 {
        "0/0".to_owned()
    } else {
        format!("{}/{}", panel.find_current + 1, total)
    };
    let count_w = if count_label.is_empty() {
        0.0
    } else {
        frame
            .measure_compat(AgentFont::Ui, app.fonts.ui_small, &count_label)
            .ceil()
            + 8.0
    };
    let count_r = Rect::new(prev_r.x - count_w, bar.y, count_w, bar.h);
    let input_r = Rect::new(
        bar.x + 6.0,
        bar.y + 3.0,
        (count_r.x - bar.x - 10.0).max(24.0),
        bar.h - 6.0,
    );
    let (mx, my) = app.mouse();
    let focused = app.focus == Focus::Agent && panel.find_open && panel.find_focused;
    panel.find_field.view.area = input_r;
    if panel.find_field.text().is_empty() {
        ui_text_small(
            frame,
            app,
            input_r.x + 2.0,
            input_r,
            t!("agent-find-placeholder"),
            p.text_dim,
            input_r,
        );
    } else {
        ui_text_small(
            frame,
            app,
            input_r.x + 2.0,
            input_r,
            panel.find_field.text(),
            p.text,
            input_r,
        );
    }
    if focused && app.blink.visible {
        let before = &panel.find_field.text()[..panel.find_field.caret().min(panel.find_field.text().len())];
        let cx = input_r.x + 2.0 + frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, before);
        frame.rect_clipped_compat(
            Rect::new(cx, input_r.y + 3.0, 1.5, (input_r.h - 6.0).max(8.0)),
            p.caret,
            0.0,
            input_r,
        );
    }
    if !count_label.is_empty() {
        ui_text_small(
            frame,
            app,
            count_r.x + 4.0,
            count_r,
            &count_label,
            p.text_muted,
            count_r,
        );
    }
    let draw_icon_btn = |frame: &mut Frame<'_>, r: Rect, icon: fn(&mut Frame<'_>, (f32, f32), Color, Rect)| {
        let hovered = app.cursor_inside() && r.contains(mx, my);
        if hovered {
            frame.rect_clipped_compat(r, p.hover, RADIUS_ROW, bar);
        }
        icon(frame, center(r), if hovered { p.text } else { p.text_muted }, bar);
    };
    draw_icon_btn(frame, prev_r, |f, c, col, clip| {
        icons::chevron(f, c, 7.0, icons::Direction::Up, col, clip);
    });
    draw_icon_btn(frame, next_r, |f, c, col, clip| {
        icons::chevron(f, c, 7.0, icons::Direction::Down, col, clip);
    });
    draw_icon_btn(frame, close_r, |f, c, col, clip| {
        icons::close(f, c, 8.0, col, clip);
    });
    panel.hits.push((input_r, Hit::AgentFindFocus));
    panel.hits.push((prev_r, Hit::AgentFindPrev));
    panel.hits.push((next_r, Hit::AgentFindNext));
    panel.hits.push((close_r, Hit::AgentFindClose));
}

fn draw_image_lightbox(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    area: Rect,
    url: &str,
) {
    let p = app.palette.clone();
    frame.rect_clipped_compat(area, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.72 }, 0.0, area);
    if let Some(winc_typeset::ImageSlot::Ready {
        picture: Some(pic), ..
    }) = panel.markdown_images.get(url)
    {
        let pad = 28.0;
        let max_w = (area.w - pad * 2.0).max(32.0);
        let max_h = (area.h - pad * 2.0).max(32.0);
        let scale = (max_w / pic.width.max(1) as f32)
            .min(max_h / pic.height.max(1) as f32)
            .min(2.0);
        let dw = (pic.width as f32 * scale).round().max(1.0) as u32;
        let dh = (pic.height as f32 * scale).round().max(1.0) as u32;
        let pixels = pic.render(dw, dh);
        let x = area.x + (area.w - pixels.width as f32) / 2.0;
        let y = area.y + (area.h - pixels.height as f32) / 2.0;
        frame.pixels((x, y), pixels.width, pixels.height, &pixels.rgba, area);
    }
    let close_r = Rect::new(area.right() - 34.0, area.y + 10.0, 24.0, 24.0);
    frame.rect_clipped_compat(close_r, p.popup_bg, RADIUS_ROW, area);
    icons::close(frame, center(close_r), 10.0, p.text, close_r);
    panel.hits.insert(0, (close_r, Hit::CloseAgentImage));
    panel.hits.push((area, Hit::CloseAgentImage));
}

/// Returns the highlighted drop target rectangle inside the Agent sidebar when dragging files over it.
pub(in crate::view) fn drop_rect(app: &App, mx: f32, my: f32) -> Option<Rect> {
    if app.file_hover() != Some(&crate::app::DropZone::Agent)
        && !(app.tree_dragging().is_some() && app.agent_takes_drop(mx, my))
    {
        return None;
    }
    let whole = app.agent_rects().body;
    Some(whole)
}

#[derive(Clone, Copy, Default)]
pub(super) struct Faux {
    pub(super) bold: bool,
    pub(super) italic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AgentFont {
    Ui,
    Mono,
    Prose,
}

fn font(kind: AgentFont, size: f32, faux: Faux) -> cpui_render::Font {
    let font = match kind {
        AgentFont::Ui => cpui_render::Font::ui(size),
        AgentFont::Mono => cpui_render::Font::mono(size),
        AgentFont::Prose => cpui_render::Font::new(winc_theme::PROSE_FONT, size),
    };
    let font = if faux.bold { font.bold() } else { font };
    if faux.italic { font.italic() } else { font }
}

trait AgentFrameCompat {
    fn measure_compat(&mut self, kind: AgentFont, size: f32, text: &str) -> f32;
    fn metrics_compat(&self, kind: AgentFont, size: f32) -> cpui_render::Metrics;
    fn advances_faux(&mut self, kind: AgentFont, faux: Faux, size: f32, chars: &[char])
    -> Vec<f32>;
    #[allow(clippy::too_many_arguments)]
    fn text_compat(
        &mut self,
        kind: AgentFont,
        size: f32,
        x: f32,
        baseline: f32,
        text: &str,
        color: Color,
        clip: Rect,
    ) -> f32;
    fn rect_clipped_compat(&mut self, rect: Rect, color: Color, radius: f32, clip: Rect);
    fn rect_corners_compat(&mut self, rect: Rect, color: Color, radii: [f32; 4], clip: Rect);
}

impl AgentFrameCompat for Frame<'_> {
    fn measure_compat(&mut self, kind: AgentFont, size: f32, text: &str) -> f32 {
        self.measure(font(kind, size, Faux::default()), text)
    }

    fn metrics_compat(&self, kind: AgentFont, size: f32) -> cpui_render::Metrics {
        self.metrics(font(kind, size, Faux::default()))
    }

    fn advances_faux(
        &mut self,
        kind: AgentFont,
        faux: Faux,
        size: f32,
        chars: &[char],
    ) -> Vec<f32> {
        self.advances(font(kind, size, faux), chars)
    }

    fn text_compat(
        &mut self,
        kind: AgentFont,
        size: f32,
        x: f32,
        baseline: f32,
        text: &str,
        color: Color,
        clip: Rect,
    ) -> f32 {
        self.text(
            font(kind, size, Faux::default()),
            (x, baseline),
            text,
            color,
            clip,
        )
    }

    fn rect_clipped_compat(&mut self, rect: Rect, color: Color, radius: f32, clip: Rect) {
        self.rect_clipped(rect, radius, color, clip);
    }

    fn rect_corners_compat(&mut self, rect: Rect, color: Color, radii: [f32; 4], clip: Rect) {
        self.rect_clipped(rect, radii, color, clip);
    }
}

/// 绘制一段可能位于流式末尾的文字。
///
/// 稳定前缀一次绘制；最后的 [`STREAM_FADE_CHARS`] 个字符按透明度逐字绘制。这里只借用
/// 现有字符串和步进宽度，不构造临时字符串或颜色数组。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_stream_text(
    frame: &mut Frame<'_>,
    font: cpui_render::Font,
    x: f32,
    baseline: f32,
    text: &str,
    base: usize,
    advances: &[f32],
    color: Color,
    clip: Rect,
    fade: Option<StreamFade>,
) {
    let Some(fade) = fade else {
        frame.text(font, (x, baseline), text, color, clip);
        return;
    };
    let chars = text.chars().count();
    let tail_start = fade
        .total_chars
        .saturating_sub(STREAM_FADE_CHARS)
        .saturating_sub(base)
        .min(chars);
    if tail_start == chars {
        frame.text(font, (x, baseline), text, color, clip);
        return;
    }
    let mut tail_byte = text.len();
    let mut tail_char = chars;
    let mut char_index = 0;
    for (byte, grapheme) in text.grapheme_indices(true) {
        if char_index >= tail_start {
            tail_byte = byte;
            tail_char = char_index;
            break;
        }
        char_index += grapheme.chars().count();
    }
    if tail_byte > 0 {
        frame.text(font, (x, baseline), &text[..tail_byte], color, clip);
    }
    let dx = if advances.len() == chars {
        advances[..tail_char].iter().sum()
    } else {
        frame.measure(font, &text[..tail_byte])
    };
    let mut offset = dx;
    let mut char_index = tail_char;
    for (byte, grapheme) in text[tail_byte..].grapheme_indices(true) {
        let byte = tail_byte + byte;
        let end = byte + grapheme.len();
        let alpha = fade.alpha(base + char_index);
        frame.text(
            font,
            (x + offset, baseline),
            &text[byte..end],
            color.alpha(color.a * alpha),
            clip,
        );
        let grapheme_chars = grapheme.chars().count();
        offset += advances
            .get(char_index..char_index + grapheme_chars)
            .map_or_else(
                || frame.measure(font, &text[byte..end]),
                |widths| widths.iter().sum(),
            );
        char_index += grapheme_chars;
    }
}

fn follow_distance(
    cards: &std::collections::VecDeque<Card>,
    from: (usize, f32),
    to: (usize, f32),
) -> f32 {
    if from.0 > to.0 {
        return -follow_distance(cards, to, from);
    }
    if from.0 == to.0 {
        return to.1 - from.1;
    }
    let mut dist = (cards[from.0].display_height() - from.1).max(0.0);
    for card in cards.iter().take(to.0).skip(from.0 + 1) {
        dist += card.display_height();
    }
    dist + to.1
}

fn follow_advance(
    cards: &std::collections::VecDeque<Card>,
    from: (usize, f32),
    step: f32,
) -> (usize, f32) {
    let mut row = from.0;
    let mut offset = from.1 + step;
    let last = cards.len().saturating_sub(1);
    while row < last && offset >= cards[row].display_height() {
        offset -= cards[row].display_height();
        row += 1;
    }
    (row, offset.max(0.0))
}

fn position_relative_to_card(
    cards: &std::collections::VecDeque<Card>,
    anchor_index: usize,
    signed_offset: f32,
) -> (usize, f32) {
    if cards.is_empty() {
        return (0, 0.0);
    }
    let last = cards.len() - 1;
    let mut row = anchor_index.min(last);
    let mut offset = signed_offset;
    while offset < 0.0 && row > 0 {
        row -= 1;
        offset += cards[row].display_height();
    }
    while row < last && offset >= cards[row].display_height() {
        offset -= cards[row].display_height();
        row += 1;
    }
    (row, offset.max(0.0))
}

pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let whole = app.agent_rects().body;
    if whole.w <= 0.0 {
        app.agent_pet.hide();
        return;
    }
    let split = app.agent_split_rects();
    // Drawing mutates the panel's field and transcript caches.
    let Some(mut panel) = app.agent.take() else {
        return;
    };
    let mut active = whole;
    if let Some((left, divider, right)) = split
        && let Some(mut peer) = app.agent_split.peer.take()
    {
        let inactive;
        (active, inactive) = if app.agent_split.focus_right {
            (right, left)
        } else {
            (left, right)
        };
        let focus = app.focus;
        app.focus = crate::app::Focus::Editor;
        draw_panel(app, frame, &mut peer, inactive, None);
        app.focus = focus;
        frame.rect(divider, app.palette.border);
        app.agent_split.peer = Some(peer);
    }
    let caption = Rect::new(
        whole.x,
        whole.y,
        whole.w,
        app.layout.top_bar.bottom() - whole.y,
    );
    frame.rect(caption, app.palette.editor_bg);
    draw_panel(app, frame, &mut panel, active, Some(whole));
    app.agent = Some(panel);
}

fn draw_panel(
    app: &mut App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    area: Rect,
    whole: Option<Rect>,
) {
    panel.hits.clear();
    panel.text_hits.clear();
    panel.table_hits.clear();
    panel.viewport = Rect::default();
    panel.queue_viewport = Rect::default();
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let p = app.palette.clone();
    frame.rect(area, p.editor_bg);
    let in_shell = app.shell.is_some();
    let pad_rect = |r: Rect| {
        if in_shell {
            // ADE 模式下外层浮动卡片已有 4px 边距，内侧收紧为上 2 / 左右 4 / 下 4，与左导航栏对齐。
            Rect::new(
                r.x + 4.0,
                r.y + 2.0,
                (r.w - 8.0).max(0.0),
                (r.h - 6.0).max(0.0),
            )
        } else {
            r.inset(SIDEBAR_GAP, SIDEBAR_GAP)
        }
    };
    let worktree_button =
        whole.and_then(|whole| draw_caption(app, frame, panel, whole, pad_rect(whole)));
    if area.h < 110.0 {
        if whole.is_some() {
            app.agent_pet.hide();
        }
        panel.field.view.area = Rect::default();
        return;
    }
    let (x, y) = app.mouse();
    let raw_body = pad_rect(area);
    // 超过配置的最大宽度（默认 800 逻辑像素）时，仅将正文与输入区水平居中并在两侧留白，顶部 Tab 栏仍保持全宽。
    let body = match app.config.agent_content_max_width() {
        Some(max_w) if raw_body.w > max_w => Rect::new(
            raw_body.x + ((raw_body.w - max_w) * 0.5).floor(),
            raw_body.y,
            max_w,
            raw_body.h,
        ),
        _ => raw_body,
    };
    let (header_bottom, project_matches) = draw_session_header(app, frame, panel, body);

    let prev_usage_popover_rect = panel.usage_popover_rect;
    panel.usage_popover_rect = Rect::default();
    let top = header_bottom + SIDEBAR_LIST_GAP;
    let mut top = if in_shell {
        top
    } else {
        draw_session_usage(app, frame, panel, body, top)
    };
    if panel.workspace_parallel && !in_shell {
        let warning = t!("agent-parallel", name = panel.backend.name());
        let lines = wrap_text(&warning, body.w, |text| {
            frame.measure_compat(AgentFont::Ui, app.fonts.ui, text)
        });
        for text in lines {
            let row = Rect::new(body.x, top, body.w, ROW);
            ui_text(frame, app, row.x, row, text, p.warning, body);
            top += ROW;
        }
    }
    let pane = area;
    let layout = draw_composer(
        app,
        frame,
        panel,
        body,
        top,
        project_matches,
        worktree_button,
    );
    let area = layout.area;
    let permission = layout.permission;
    let focused = layout.focused;
    let worktree_button = layout.worktree_button;

    if area.h > 0.0 {
        match panel.tab {
            Tab::Chat if panel.approval().is_some() => draw_approval(app, frame, panel, area),
            Tab::Chat if panel.elicitation().is_some() => draw_elicitation(app, frame, panel, area),
            Tab::Chat => {
                let mut chat = area;
                if panel.find_open {
                    panel.find_query = panel.find_field.text().to_owned();
                    let bar_h = 28.0_f32.min(chat.h);
                    let bar = Rect::new(chat.x, chat.y, chat.w, bar_h);
                    chat.y += bar_h + 2.0;
                    chat.h = (chat.h - bar_h - 2.0).max(0.0);
                    draw_find_bar(app, frame, panel, bar);
                }
                let thinking = panel.thinking();
                if thinking {
                    let height = ROW.min(area.h);
                    chat.h -= height;
                    let row = Rect::new(area.x, chat.bottom(), area.w, height);
                    draw_thinking(app, frame, row);
                }
                if panel
                    .transcript()
                    .is_none_or(|transcript| transcript.cards.is_empty())
                {
                    panel.viewport = chat;
                    if !thinking {
                        draw_empty_chat(app, frame, chat, panel.backend);
                    }
                } else {
                    draw_chat(app, frame, panel, chat);
                }
            }
            Tab::Changes => p0::draw_changes_tab(app, frame, panel, area),
            Tab::History => p0::draw_history_tab(app, frame, panel, area),
            Tab::Models | Tab::Backends => draw_catalog(app, frame, panel, area),
        }
    }
    if whole.is_some() {
        if app.agent_pet_enabled() {
            pet::draw(app, frame, panel, pane, layout.send);
        } else {
            app.agent_pet.hide();
        }
    }
    if let Some(url) = panel.lightbox_image.clone() {
        draw_image_lightbox(app, frame, panel, pane, &url);
    }
    if !in_shell && panel.workspace_prompt_open() {
        draw_workspace_prompt(app, frame, panel, body);
    } else if panel.permissions_open {
        draw_permissions(app, frame, panel, body, permission);
    } else if in_shell
        && panel.client_picker_open
        && let Some(button) = worktree_button
    {
        draw_client_picker(
            app,
            frame,
            panel,
            whole.unwrap_or(pane).inset(SIDEBAR_GAP, SIDEBAR_GAP),
            button,
        );
    } else if in_shell
        && let Some(anchor) = layout.usage_ring
        && (panel.usage_popover_open
            || (app.cursor_inside()
                && (anchor.contains(x, y) || prev_usage_popover_rect.contains(x, y))))
    {
        draw_usage_popover(app, frame, panel, body, anchor);
    } else if !in_shell
        && panel.worktree_open
        && let Some(button) = worktree_button
    {
        draw_worktrees(
            app,
            frame,
            panel,
            whole.unwrap_or(pane).inset(SIDEBAR_GAP, SIDEBAR_GAP),
            button,
        );
    } else if focused && app.ime.field_preedit.is_empty() {
        let choices: Vec<_> = panel.completion.items().collect();
        let total = choices.len();
        let visible = total.min(((area.h / TREE_ROW) as usize).min(10));
        if visible > 0 {
            let selected = panel.completion.selected().min(total - 1);
            let start = selected
                .saturating_sub(visible - 1)
                .min(total.saturating_sub(visible));
            let popup = Rect::new(
                area.x,
                area.bottom() - visible as f32 * TREE_ROW,
                area.w,
                visible as f32 * TREE_ROW,
            );
            surface(frame, popup, p.popup_bg, p.border, RADIUS_ROW, area);
            let mut overlay = Vec::new();
            for (slot, (label, description, is_selected)) in
                choices.into_iter().skip(start).take(visible).enumerate()
            {
                let index = start + slot;
                let row = Rect::new(
                    popup.x + 1.0,
                    popup.y + slot as f32 * TREE_ROW,
                    (popup.w - 2.0).max(0.0),
                    TREE_ROW,
                );
                let hovered = app.cursor_inside() && row.contains(x, y);
                draw_button(frame, &p, row, popup, hovered, is_selected);
                let inner = row.inset(SIDEBAR_GAP, 0.0);
                if let Some(desc) = description {
                    let label_w = frame
                        .measure_compat(AgentFont::Ui, app.fonts.ui, label)
                        .min(inner.w * 0.55);
                    let label_rect = Rect::new(inner.x, inner.y, label_w, inner.h);
                    let label_text = ellipsize(frame, label, app.fonts.ui, label_rect.w);
                    ui_text(
                        frame,
                        app,
                        label_rect.x,
                        label_rect,
                        &label_text,
                        p.text,
                        label_rect,
                    );
                    let desc_x = label_rect.right() + SIDEBAR_GAP;
                    let desc_w = (inner.right() - desc_x).max(0.0);
                    if desc_w > 16.0 {
                        let desc_rect = Rect::new(desc_x, inner.y, desc_w, inner.h);
                        let desc_text = ellipsize(frame, desc, app.fonts.ui_small, desc_rect.w);
                        ui_text_small(
                            frame,
                            app,
                            desc_rect.x,
                            desc_rect,
                            &desc_text,
                            p.text_muted,
                            desc_rect,
                        );
                    }
                } else {
                    let label_text = ellipsize(frame, label, app.fonts.ui, inner.w);
                    ui_text(frame, app, inner.x, inner, &label_text, p.text, inner);
                }
                overlay.push((row, Hit::Complete(index)));
            }
            panel.hits.splice(0..0, overlay);
        }
    }
}

fn permission_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => t!("agent-permission-ask"),
        PermissionMode::AutoReview => t!("agent-permission-auto"),
        PermissionMode::FullAccess => t!("agent-permission-full"),
    }
}

fn button_width(app: &App, frame: &mut Frame<'_>, label: &str) -> f32 {
    frame
        .measure_compat(AgentFont::Ui, app.fonts.ui, label)
        .ceil()
        + 2.0 * SIDEBAR_GAP
}

fn surface(frame: &mut Frame<'_>, rect: Rect, fill: Color, edge: Color, radius: f32, clip: Rect) {
    frame.rect_clipped_compat(rect, edge, radius, clip);
    frame.rect_clipped_compat(rect.inset(1.0, 1.0), fill, radius - 1.0, clip);
}

fn draw_thinking(app: &App, frame: &mut Frame<'_>, row: Rect) {
    const PERIOD: f32 = 1.8;
    const STRIPS: usize = 16;

    let x = row.x + CARD_PAD;
    let label = t!("agent-thinking");
    let end = ui_text_small(frame, app, x, row, label, app.palette.text_muted, row);
    let text_clip = row.intersect(Rect::new(x, row.y, end - x, row.h));

    // Clip the highlight to the glyphs by painting the same text in narrow strips.
    let width = ((end - x) * 0.65).max(1.0);
    let seconds = icons::spin_turn() / winc_theme::SPIN_SPEED;
    let phase = (seconds / PERIOD).fract();
    let left = x - width + (end - x + width) * phase;
    let strip_width = width / STRIPS as f32;
    for index in 0..STRIPS {
        let offset = index as f32 + 0.5;
        let strength = (std::f32::consts::PI * offset / STRIPS as f32).sin();
        let strip = Rect::new(left + index as f32 * strip_width, row.y, strip_width, row.h);
        let clip = text_clip.intersect(strip);
        if clip.w > 0.0 {
            ui_text_small(
                frame,
                app,
                x,
                row,
                label,
                app.palette.text.alpha(strength),
                clip,
            );
        }
    }
}

fn draw_empty_chat(app: &App, frame: &mut Frame<'_>, area: Rect, backend: Backend) {
    if area.h < 110.0 {
        return;
    }
    let p = &*app.palette;
    let top = area.y + (area.h * 0.25).min(130.0);
    let center = area.x + area.w / 2.0;
    crate::ui_kit::draw_client_icon(
        frame,
        backend.key(),
        (center, top + BUTTON / 2.0),
        26.0,
        p.text_muted,
        area,
    );
    let label = t!("agent-empty-chat", name = backend.name());
    let width = frame.measure_compat(AgentFont::Ui, app.fonts.ui, &label);
    let row = Rect::new(area.x, top + BUTTON + SIDEBAR_LIST_GAP, area.w, TREE_ROW);
    ui_text(
        frame,
        app,
        (center - width / 2.0).max(area.x),
        row,
        &label,
        p.text_muted,
        area,
    );
}

fn draw_catalog(app: &App, frame: &mut Frame<'_>, panel: &mut Panel, area: Rect) {
    let mut rows: Vec<(String, Hit, bool)> = match panel.tab {
        Tab::History => Vec::new(),
        Tab::Models => panel
            .models()
            .iter()
            .map(|model| {
                let label = if model.is_default {
                    t!("agent-model-default", name = model.name.as_str())
                } else {
                    model.name.clone()
                };
                (
                    label,
                    Hit::ChooseModel(model.id.clone()),
                    panel.model().is_some_and(|m| m.id == model.id),
                )
            })
            .collect(),
        Tab::Backends => Backend::ordered(app.config.agent_client_order())
            .into_iter()
            .map(|backend| {
                (
                    backend.name().into(),
                    Hit::ChooseBackend(backend),
                    panel.backend == backend,
                )
            })
            .collect(),
        _ => return,
    };
    if panel.tab == Tab::Models {
        rows.extend(
            panel
                .model()
                .into_iter()
                .flat_map(|model| &model.efforts)
                .map(|effort| {
                    (
                        format!("{} · {}", t!("agent-effort"), effort),
                        Hit::ChooseEffort(effort.clone()),
                        panel.effort() == Some(effort),
                    )
                }),
        );
    }
    panel.viewport = area;
    if panel.more() {
        rows.push((t!("agent-more").into(), Hit::More, false));
    }
    if rows.is_empty() {
        let label = match panel.tab {
            Tab::History => std::borrow::Cow::Owned(t!(
                "agent-backend-history-empty",
                name = panel.backend.name()
            )),
            _ => std::borrow::Cow::Borrowed(t!("agent-models-empty")),
        };
        let row = Rect::new(area.x, area.y, area.w, ROW);
        ui_text(frame, app, row.x, row, &label, app.palette.text_muted, area);
        panel.max_scroll = 0.0;
        return;
    }
    let stride = TREE_ROW + BUTTON_GAP;
    panel.max_scroll = (rows.len() as f32 * stride - area.h).max(0.0);
    panel.scroll = panel.scroll.min(panel.max_scroll);
    let first = (panel.scroll / stride) as usize;
    let switching =
        app.shell.is_none() && panel.tab == Tab::Backends && panel.backend_switch_blocked();
    let is_backends = panel.tab == Tab::Backends;
    let (mx, my) = app.mouse();
    let mut actions = Actions {
        app,
        frame,
        hits: &mut panel.hits,
    };
    for (index, (label, hit, selected)) in rows.into_iter().enumerate().skip(first) {
        let y = area.y + index as f32 * stride - panel.scroll;
        if y >= area.bottom() {
            break;
        }
        let row = Rect::new(area.x, y, area.w, TREE_ROW).intersect(area);
        if is_backends && let Hit::ChooseBackend(backend) = hit {
            let enabled = !switching || selected;
            let hovered = enabled && app.cursor_inside() && row.contains(mx, my);
            draw_button(actions.frame, &app.palette, row, area, hovered, selected);
            let color = if !enabled {
                app.palette.text_dim
            } else if selected || hovered {
                app.palette.text
            } else {
                app.palette.text_muted
            };
            crate::ui_kit::draw_client_icon(
                actions.frame,
                backend.key(),
                (row.x + 14.0, center(row).1),
                14.0,
                color,
                row,
            );
            let text_x = row.x + 28.0;
            let text = ellipsize(
                actions.frame,
                &label,
                app.fonts.ui,
                (row.right() - text_x - 6.0).max(0.0),
            );
            ui_text(actions.frame, app, text_x, row, &text, color, row);
            if enabled {
                actions.hits.push((row, hit));
            }
        } else {
            actions.button(row, &label, hit, selected, !switching || selected);
        }
    }
}

pub(crate) struct CardLayout {
    width: f32,
    size: f32,
    nowrap: bool,
    show_raw: bool,
    palette: std::sync::Arc<winc_theme::Palette>,
    expanded: bool,
    show_all_output: bool,
    user_overflow: bool,
    user_preview_rows: usize,
    body: Body,
}

impl CardLayout {
    pub(crate) fn command_max_scroll(&self) -> f32 {
        match &self.body {
            Body::Command(command) => command.output_max_scroll,
            _ => 0.0,
        }
    }

    pub(crate) fn find_markdown_anchor(&self, anchor: &str) -> Option<(f32, f32)> {
        let Body::Markdown(blocks) = &self.body else {
            return None;
        };
        blocks.iter().find_map(|block| block.find_anchor(anchor))
    }

    pub(crate) fn scroll_table(&mut self, section: usize, table: usize, pixels: f32) {
        if let Body::Markdown(blocks) = &mut self.body
            && let Some(block) = blocks.get_mut(section)
        {
            block.scroll_table(table, pixels);
        }
    }

    pub(crate) fn selected_text(&self, selection: TextSelection) -> String {
        let (first, last) = selection.ordered();
        let mut runs: Box<dyn Iterator<Item = &str> + '_> = match &self.body {
            Body::Lines(lines) => Box::new(lines.iter().map(|line| line.text.as_str())),
            Body::Plan(plan) => Box::new(plan.rows.iter().map(|row| row.text.as_str())),
            Body::Command(command) => Box::new(command.section_texts()),
            Body::Diff(diff) => Box::new(diff.section_texts()),
            Body::Markdown(blocks) => Box::new(blocks.iter().map(markdown::RichBlock::text)),
        };
        runs.by_ref()
            .enumerate()
            .skip(first.section)
            .take(last.section - first.section + 1)
            .map(|(section, text)| {
                let from = if section == first.section {
                    first.offset
                } else {
                    0
                };
                let to = if section == last.section {
                    last.offset
                } else {
                    usize::MAX
                };
                text.chars()
                    .skip(from)
                    .take(to.saturating_sub(from))
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

enum Body {
    Lines(Vec<Line>),
    Plan(plan::PlanBody),
    Command(command::CommandBody),
    Diff(diff::DiffBody),
    Markdown(Vec<markdown::RichBlock>),
}

struct Line {
    text: String,
    font: AgentFont,
    advances: std::sync::Arc<[f32]>,
}

fn wrap_lines(
    frame: &mut Frame<'_>,
    app: &App,
    text: &str,
    width: f32,
    font: AgentFont,
) -> Vec<Line> {
    text.split('\n')
        .flat_map(|text| {
            wrap_text(text, width.max(4.0), |text| {
                frame.measure_compat(font, app.fonts.ui, text)
            })
            .into_iter()
            .map(|text| Line {
                text: text.to_owned(),
                font,
                advances: std::sync::Arc::default(),
            })
        })
        .collect()
}

fn compact_tool_card(card: &Card) -> bool {
    !card.expanded
        && matches!(
            card.item.kind,
            ItemKind::Command
                | ItemKind::Read
                | ItemKind::Search
                | ItemKind::Test
                | ItemKind::Subagent
                | ItemKind::Compaction
                | ItemKind::FileChange
                | ItemKind::Tool
        )
}

fn card_header_height(kind: ItemKind) -> f32 {
    if matches!(
        kind,
        ItemKind::User | ItemKind::Message | ItemKind::Commentary
    ) {
        0.0
    } else {
        TREE_ROW
    }
}

fn card_pad_x(kind: ItemKind) -> f32 {
    if kind == ItemKind::User {
        USER_MESSAGE_PAD_X
    } else {
        CARD_PAD
    }
}

fn content_top(kind: ItemKind) -> f32 {
    if kind == ItemKind::User {
        USER_MESSAGE_PAD_Y
    } else {
        CONTENT_TOP
    }
}

fn layout_card(frame: &mut Frame<'_>, app: &App, card: &mut Card, width: f32) {
    let pad_x = card_pad_x(card.item.kind);
    let width = if card.item.kind == ItemKind::User {
        let limit = if width < 360.0 {
            width - 12.0
        } else {
            width * 0.85
        };
        let text_width = card
            .item
            .text
            .lines()
            .map(|line| frame.measure_compat(AgentFont::Ui, app.fonts.ui, line))
            .fold(0.0, f32::max);
        (text_width + 2.0 * pad_x).ceil().min(limit.max(4.0))
    } else {
        width
    };
    let user_preview_rows = if card.item.kind == ItemKind::User {
        app.config.agent_user_message_preview_lines()
    } else {
        0
    };
    let nowrap = app.state.markdown_code_nowrap;
    let show_raw = card.show_raw;
    let layout = card.layout.as_ref();
    let same_geometry = layout.is_some_and(|layout| {
        layout.width == width
            && layout.size == app.fonts.ui
            && layout.nowrap == nowrap
            && layout.show_raw == show_raw
            && layout.user_preview_rows == user_preview_rows
            && std::sync::Arc::ptr_eq(&layout.palette, &app.palette)
    });
    if same_geometry
        && !card.dirty
        && layout.is_some_and(|layout| {
            layout.expanded == card.expanded && layout.show_all_output == card.show_all_output
        })
    {
        return;
    }
    let content_width = (width - 2.0 * pad_x).max(4.0);
    let compact = compact_tool_card(card);
    let mut user_overflow = false;
    let body = if compact {
        Body::Lines(Vec::new())
    } else if matches!(card.item.kind, ItemKind::Message | ItemKind::Commentary) && !show_raw {
        let previous = card
            .layout
            .take()
            .filter(|_| same_geometry)
            .and_then(|layout| match layout.body {
                Body::Markdown(blocks) => Some(blocks),
                Body::Lines(_) | Body::Plan(_) | Body::Command(_) | Body::Diff(_) => None,
            });
        Body::Markdown(markdown::layout(
            frame,
            app,
            &card.item.text,
            content_width,
            previous.unwrap_or_default(),
            &card.toggled_markdown,
            &mut card.markdown_memo,
            app.palette.group_bg,
            nowrap,
        ))
    } else if card.is_command_card() && card.expanded {
        Body::Command(command::layout(frame, app, card, content_width))
    } else if let Some(diff_body) = (card.item.kind == ItemKind::FileChange && card.expanded)
        .then(|| diff::layout_card(frame, app, card, content_width))
        .flatten()
    {
        Body::Diff(diff_body)
    } else if let Some(plan_body) = (card.item.kind == ItemKind::Plan)
        .then(|| plan::layout(frame, app, &card.item.text, content_width, card.expanded))
        .flatten()
    {
        Body::Plan(plan_body)
    } else {
        let prose = matches!(
            card.item.kind,
            ItemKind::User | ItemKind::Plan | ItemKind::Error
        );
        let text = if matches!(card.item.kind, ItemKind::User | ItemKind::Plan)
            || show_raw
            || card.expanded
        {
            card.item.text.as_str()
        } else {
            winc_agent::prefix(&card.item.text, 512)
        };
        let font = if prose {
            AgentFont::Ui
        } else {
            AgentFont::Mono
        };
        let mut lines = wrap_lines(frame, app, text, content_width, font);
        if card.item.kind == ItemKind::User {
            user_overflow = lines.len() > user_preview_rows;
            if !card.expanded {
                lines.truncate(user_preview_rows);
            }
        } else if !card.expanded && !show_raw {
            lines.truncate(if card.item.kind == ItemKind::Plan {
                plan::COLLAPSED_MAX_STEPS
            } else {
                2
            });
        }
        if card.expanded && !card.item.output.is_empty() {
            lines.extend(wrap_lines(
                frame,
                app,
                &card.item.output,
                content_width,
                AgentFont::Mono,
            ));
        }
        for line in &mut lines {
            let chars: Vec<_> = line.text.chars().collect();
            line.advances = frame
                .advances_faux(font, Faux::default(), app.fonts.ui, &chars)
                .into();
        }
        Body::Lines(lines)
    };
    let footer = if card.message_time.is_some() {
        match card.item.kind {
            ItemKind::User => MESSAGE_FOOTER + 2.0 * SIDEBAR_LIST_GAP,
            ItemKind::Message => MESSAGE_FOOTER + SIDEBAR_LIST_GAP,
            _ => 0.0,
        }
    } else {
        0.0
    };
    card.height = card_header_height(card.item.kind)
        + footer
        + if user_overflow { ROW } else { 0.0 }
        + if compact {
            BUTTON_GAP
        } else if card.item.kind == ItemKind::User {
            2.0 * USER_MESSAGE_PAD_Y + CARD_GAP
        } else {
            CONTENT_TOP + SIDEBAR_LIST_GAP + CARD_GAP
        }
        + match &body {
            Body::Lines(lines) => lines.len() as f32 * ROW,
            Body::Plan(plan) => plan.rows.len() as f32 * ROW,
            Body::Command(command) => command.height,
            Body::Diff(diff) => diff.height,
            Body::Markdown(blocks) => blocks.last().map_or(0.0, markdown::RichBlock::bottom),
        };
    card.dirty = false;
    card.layout = Some(CardLayout {
        width,
        size: app.fonts.ui,
        nowrap,
        show_raw,
        palette: app.palette.clone(),
        expanded: card.expanded,
        show_all_output: card.show_all_output,
        user_overflow,
        user_preview_rows,
        body,
    });
}

struct SelectionPaint {
    hits: Vec<TextHit>,
    table_hits: Vec<(Rect, [usize; 3])>,
    selection: Option<TextSelection>,
    card: usize,
    ranges: Option<TextSectionRanges>,
}

struct TextSectionRanges {
    card: usize,
    section: usize,
    words: std::sync::Arc<[(usize, usize)]>,
    paragraphs: std::sync::Arc<[(usize, usize)]>,
    section_len: usize,
}

impl SelectionPaint {
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        frame: &mut Frame<'_>,
        app: &App,
        section: usize,
        offset: usize,
        x: f32,
        rect: Rect,
        clip: Rect,
        advances: std::sync::Arc<[f32]>,
        text: &str,
        section_len: usize,
    ) {
        let width = advances.iter().sum::<f32>();
        let hit_source = if rect.w > 0.0 {
            Rect::new(rect.x, rect.y, rect.w.max(x + width - rect.x), rect.h)
        } else {
            Rect::new(x, rect.y, width, rect.h)
        };
        let hit = hit_source.intersect(clip);
        if hit.w <= 0.0 || hit.h <= 0.0 {
            return;
        }
        let rect = Rect::new(x, rect.y, width, rect.h);
        if let Some(selection) = self.selection.filter(|s| s.card == self.card) {
            let (first, last) = selection.ordered();
            if (first.section..=last.section).contains(&section) {
                let from = if section == first.section {
                    first.offset.saturating_sub(offset)
                } else {
                    0
                };
                let to = if section == last.section {
                    last.offset.saturating_sub(offset)
                } else {
                    advances.len()
                };
                let from = from.min(advances.len());
                let to = to.min(advances.len());
                if from < to {
                    let left = x + advances[..from].iter().sum::<f32>();
                    let width = advances[from..to].iter().sum();
                    frame.rect_clipped_compat(
                        Rect::new(left, rect.y, width, rect.h),
                        app.palette.selection,
                        0.0,
                        clip,
                    );
                }
            }
        }
        let (words, paragraphs, section_len) = match self
            .ranges
            .as_ref()
            .filter(|ranges| ranges.card == self.card && ranges.section == section)
        {
            Some(ranges) => (
                ranges.words.clone(),
                ranges.paragraphs.clone(),
                ranges.section_len,
            ),
            None => {
                let words: std::sync::Arc<[(usize, usize)]> = word_ranges(text).into();
                let paragraphs: std::sync::Arc<[(usize, usize)]> = paragraph_ranges(text).into();
                self.ranges = Some(TextSectionRanges {
                    card: self.card,
                    section,
                    words: words.clone(),
                    paragraphs: paragraphs.clone(),
                    section_len,
                });
                (words, paragraphs, section_len)
            }
        };
        self.hits.push(TextHit {
            card: self.card,
            point: TextPoint { section, offset },
            rect: hit,
            x,
            advances,
            words,
            paragraphs,
            section_len,
        });
    }
}

fn word_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut previous = None;
    for (offset, ch) in text.chars().enumerate() {
        let class = if ch.is_whitespace() {
            0
        } else if ch.is_alphanumeric() || ch == '_' {
            1
        } else {
            2
        };
        if previous.is_some_and(|previous| previous != class) {
            ranges.push((start, offset));
            start = offset;
        }
        previous = Some(class);
    }
    if previous.is_some() {
        ranges.push((start, text.chars().count()));
    }
    ranges
}

fn paragraph_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (offset, ch) in text.chars().enumerate() {
        if ch == '\n' {
            if start < offset {
                ranges.push((start, offset));
            }
            start = offset + 1;
        }
    }
    let end = text.trim_end_matches(['\r', '\n']).chars().count();
    if start < end {
        ranges.push((start, end));
    }
    ranges
}

fn paint_lines(frame: &mut Frame<'_>, app: &App, lines: &[Line], x: f32, top: f32, clip: Rect) {
    let first = ((clip.y - top) / ROW).floor().max(0.0) as usize;
    for (i, line) in lines.iter().enumerate().skip(first) {
        let y = top + i as f32 * ROW;
        if y >= clip.bottom() {
            break;
        }
        let rect = Rect::new(x, y, (clip.right() - x - 5.0).max(0.0), ROW);
        let color = app.palette.text;
        if matches!(line.font, AgentFont::Mono) {
            frame.rect_clipped_compat(rect, app.palette.editor_bg, 0.0, clip);
        }
        frame.text_compat(
            line.font,
            app.fonts.ui,
            x,
            ui_baseline(app, rect, app.fonts.ui),
            &line.text,
            color,
            clip,
        );
    }
}

struct Actions<'app, 'frame, 'target> {
    app: &'app App,
    frame: &'frame mut Frame<'target>,
    hits: &'frame mut Vec<(Rect, Hit)>,
}

impl Actions<'_, '_, '_> {
    fn alert_button(&mut self, area: Rect, label: &str, hit: Hit, enabled: bool, alert: Color) {
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let p = self.app.palette.clone();
        let (x, y) = self.app.mouse();
        let hovered = enabled && area.contains(x, y);
        let (fill, color) = if enabled {
            (alert, p.frame_bg)
        } else {
            (alert.alpha(0.12), alert)
        };
        self.frame.rect_clipped(area, RADIUS_ROW, fill, area);
        if hovered {
            self.frame.rect_clipped(area, RADIUS_ROW, p.hover, area);
        }
        let text = area.inset(SIDEBAR_LIST_GAP, 0.0);
        let label = ellipsize(self.frame, label, self.app.fonts.ui_small, text.w);
        let width = self
            .frame
            .measure_compat(AgentFont::Ui, self.app.fonts.ui_small, &label);
        let at = (center(area).0 - width / 2.0).round();
        ui_text_small(self.frame, self.app, at, area, &label, color, text);
        if enabled {
            self.hits.push((area, hit));
        }
    }

    fn button(&mut self, area: Rect, label: &str, hit: Hit, emphasized: bool, enabled: bool) {
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let left = matches!(
            hit,
            Hit::Expand(_)
                | Hit::ToggleProcess(_)
                | Hit::Open(_, false)
                | Hit::OpenUrl(_)
                | Hit::ChooseSession(_, _)
                | Hit::ChooseModel(_)
                | Hit::ChooseEffort(_)
                | Hit::Complete(_)
        );
        let p = self.app.palette.clone();
        let (x, y) = self.app.mouse();
        let hovered = enabled && area.contains(x, y);
        if emphasized && !left
            || matches!(
                hit,
                Hit::Decide(..) | Hit::ElicitSubmit | Hit::ElicitDecline | Hit::ElicitCancel
            )
        {
            let role = if emphasized {
                ButtonRole::Primary
            } else {
                ButtonRole::Normal
            };
            let label = ellipsize(
                self.frame,
                label,
                self.app.fonts.ui,
                (area.w - 2.0 * SIDEBAR_LIST_GAP).max(0.0),
            );
            draw_action_button(self.app, self.frame, area, &label, role, enabled, hovered);
        } else {
            draw_button(self.frame, &p, area, area, hovered, emphasized);
            let text = area.inset(SIDEBAR_LIST_GAP, 0.0);
            let label = ellipsize(self.frame, label, self.app.fonts.ui_small, text.w);
            let at = if left {
                text.x
            } else {
                let width =
                    self.frame
                        .measure_compat(AgentFont::Ui, self.app.fonts.ui_small, &label);
                (center(area).0 - width / 2.0).round()
            };
            let color = if enabled { p.text } else { p.text_dim };
            ui_text_small(self.frame, self.app, at, area, &label, color, text);
        }
        if enabled {
            self.hits.push((area, hit));
        }
    }
}

pub(super) fn tooltip(app: &App) -> Option<(Rect, String)> {
    if !app.cursor_inside() {
        return None;
    }
    let (x, y) = app.mouse();
    let panel = app.agent_panel_at(x, y)?;
    if !panel.shown {
        return None;
    }
    std::iter::once(panel).find_map(|panel| {
        panel.hits.iter().find_map(|(rect, hit)| {
            if !rect.contains(x, y) {
                return None;
            }
            let label = match hit {
                Hit::Maximize if panel.maximized => t!("agent-restore-panel"),
                Hit::Maximize => t!("agent-maximize-panel"),
                Hit::Split if app.agent_split.open => t!("agent-close-split"),
                Hit::Split => t!("agent-open-split"),
                Hit::Close => t!("agent-close-sidebar"),
                Hit::New => t!("agent-new"),
                Hit::Show(Tab::History) => t!("agent-history"),
                Hit::Retry => t!("agent-reconnect"),
                Hit::ForceReconnect if panel.connection == Connection::Connecting => {
                    t!("agent-force-reconnect-tooltip")
                }
                Hit::ForceReconnect => t!("agent-force-retry-tooltip"),
                Hit::SwitchProject => t!("agent-switch-project"),
                Hit::WorkspaceTab(path) | Hit::CloseWorkspace(path) if app.experiment_index(path).and_then(|i|app.git.worktrees.get(i)).is_some_and(|w|w.origin.is_some()) => {
                    let tree = app.git.worktrees.get(app.experiment_index(path)?)?;
                    let source = &tree.origin.as_ref()?.branch;
                    let origin = app
                        .git
                        .worktrees
                        .iter()
                        .find(|w| w.branch() == Some(source));
                    let count = match (app.git.root.as_ref(), origin) {
                        (Some(root), Some(base)) if root == path => {
                            app.worktree_divergence(&base.path).map(|(n, _)| n)
                        }
                        (Some(root), Some(base)) if root == &base.path => {
                            app.worktree_divergence(path).map(|(_, n)| n)
                        }
                        _ => None,
                    }
                    .map_or_else(|| "—".to_owned(), |n| n.to_string());
                    let changes = app.place_state(path).changes;
                    return Some((
                        *rect,
                        t!(
                            "git-experiment-tip",
                            name = source.as_str(),
                            count = count.as_str(),
                            files = changes
                        ),
                    ));
                }
                Hit::ToggleWorktrees => t!("agent-worktree-tooltip"),
                Hit::Compact => t!("agent-compact-tooltip"),
                Hit::RevertAll | Hit::RevertFile(_) => t!("agent-revert-tooltip"),
                Hit::ForkSession(_, _) => t!("agent-fork-tooltip"),
                Hit::StartRenameSession(_, _) => t!("agent-rename-tooltip"),
                Hit::ArchiveSession(_, _) => t!("agent-archive-tooltip"),
                Hit::CopyCommand(_) => t!("agent-copy-command"),
                Hit::CopyCommandOutput(_) => t!("agent-copy-output"),
                Hit::OpenCommandOutput(_) => t!("agent-open-output"),
                Hit::RunCommand(_) => t!("agent-run-terminal"),
                Hit::CopyQuote(_) => t!("agent-copy"),
                Hit::ToggleAgentCodeWrap => {
                    if app.state.markdown_code_nowrap {
                        t!("preview-markdown-code-wrap-on")
                    } else {
                        t!("preview-markdown-code-wrap-off")
                    }
                }
                Hit::RunAgentCode(_) => t!("agent-menu-run-code"),
                Hit::ExpandAgentDiagram(_) => t!("agent-menu-expand-diagram"),
                Hit::CopyLabeled("MD", _) => t!("agent-copy-table-md"),
                Hit::CopyLabeled("CSV", _) => t!("agent-copy-table-csv"),
                Hit::CopyLabeled("LaTeX", _) => t!("agent-copy-latex"),
                Hit::OpenUrl(url) => return Some((*rect, url.clone())),
                Hit::Open(link, _) => return Some((*rect, link.path_str().into_owned())),
                Hit::JumpMarkdownAnchor(_, anchor) => return Some((*rect, anchor.clone())),
                Hit::ToggleTaskDock => t!("agent-toggle-tasks-tooltip"),
                Hit::ToggleUsagePopover => t!("agent-usage-tooltip"),
                Hit::Show(Tab::Models) => {
                    let name = panel
                        .model()
                        .map_or(t!("agent-model-tooltip"), |m| m.name.as_str());
                    return Some((*rect, name.to_owned()));
                }
                Hit::TogglePermissions => {
                    let detail = if panel.backend == Backend::Antigravity
                        && panel.current_skip_permissions()
                    {
                        t!("agent-antigravity-skip-permissions-detail")
                    } else if panel.backend == Backend::Codex {
                        match panel.current_permissions() {
                            PermissionMode::Ask => t!("agent-permission-ask-detail"),
                            PermissionMode::AutoReview => t!("agent-permission-auto-detail"),
                            PermissionMode::FullAccess => t!("agent-permission-full-detail"),
                        }
                    } else {
                        t!("agent-permission-ask")
                    };
                    return Some((*rect, detail.to_owned()));
                }
                Hit::ToggleClientPicker => t!("agent-new-session-picker-tooltip"),
                Hit::CloseSession(_, _) => t!("agent-close-session-tooltip"),
                Hit::CloseWorkspace(_) => t!("agent-close-workspace-tooltip"),
                Hit::Follow => t!("agent-follow-tooltip"),
                Hit::SessionTab(backend, id) => {
                    let title = panel
                        .session_tabs()
                        .into_iter()
                        .find(|tab| tab.backend == *backend && tab.id == *id)
                        .map(|tab| tab.title)?;
                    return Some((*rect, title));
                }
                Hit::WorkspaceTab(path) => {
                    return Some((*rect, path.to_string_lossy().into_owned()));
                }
                Hit::Expand(ordinal) => {
                    let detail = panel.current().and_then(|session| {
                        let card = session
                            .transcript
                            .cards
                            .get(ordinal.checked_sub(session.transcript.first)?)?;
                        if !matches!(
                            card.item.kind,
                            ItemKind::Read
                                | ItemKind::Search
                                | ItemKind::Command
                                | ItemKind::Test
                                | ItemKind::FileChange
                                | ItemKind::Tool
                                | ItemKind::Subagent
                        ) {
                            return None;
                        }
                        if card.item.files.len() == 1 {
                            return Some(card.item.files[0].to_string_lossy().into_owned());
                        }
                        if !card.item.files.is_empty() {
                            return Some(
                                card.item
                                    .files
                                    .iter()
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                            );
                        }
                        let text = card.item.text.trim();
                        (!text.is_empty()).then(|| winc_agent::prefix(text, 512).to_owned())
                    })?;
                    return Some((*rect, detail));
                }
                _ => return None,
            };
            Some((*rect, label.to_owned()))
        })
    })
}
