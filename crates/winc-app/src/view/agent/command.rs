//! Dedicated terminal-card layout, ANSI parser, and structured approval helper
//! for Agent `ItemKind::Command` and `ItemKind::Test` cards.

use std::path::Path;
use std::sync::Arc;

use cpui_render::{Color, Font, Frame, Rect};

use super::markdown::{draw_copy_icon, link_hit};
use super::*;

pub(super) const LIVE_TAIL_MAX_LINES: usize = 5;
pub(super) const EXPANDED_OUTPUT_MAX_LINES: usize = 10;
const BOX_RADIUS: f32 = 5.0;
const BOX_PAD_X: f32 = 8.0;
const BOX_PAD_Y: f32 = 6.0;
const SUB_HEADER_H: f32 = 22.0;
const FOOTER_H: f32 = 22.0;
const BOX_GAP: f32 = 6.0;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct StyledRun {
    pub(super) text: String,
    pub(super) color: Color,
    pub(super) bold: bool,
    pub(super) width: f32,
}

#[derive(Clone, Debug)]
pub(super) struct StyledLine {
    pub(super) text: String,
    pub(super) advances: Arc<[f32]>,
    pub(super) runs: Vec<StyledRun>,
}

pub(super) struct CommandBody {
    pub(super) live_tail: bool,
    pub(super) font_size: f32,
    pub(super) line_h: f32,
    pub(super) prompt_w: f32,
    pub(super) cmd_box_h: f32,
    pub(super) command_lines: Vec<StyledLine>,
    pub(super) total_output_lines: usize,
    pub(super) has_output: bool,
    pub(super) has_footer: bool,
    pub(super) output_box_h: f32,
    pub(super) output_viewport_h: f32,
    pub(super) output_max_scroll: f32,
    pub(super) output_lines: Vec<StyledLine>,
    pub(super) height: f32,
}

impl CommandBody {
    pub(super) fn section_texts(&self) -> impl Iterator<Item = &str> {
        self.command_lines
            .iter()
            .chain(&self.output_lines)
            .map(|line| line.text.as_str())
    }
}

#[derive(Clone, Copy, Default)]
struct AnsiStyle {
    fg: Option<Color>,
    bold: bool,
    dim: bool,
}

impl AnsiStyle {
    fn resolved_color(self, p: &crate::theme::Palette) -> Color {
        let base = self.fg.unwrap_or(p.text);
        if self.dim {
            base.alpha(base.a * 0.68)
        } else {
            base
        }
    }
}

#[derive(Clone)]
struct RawSegment {
    text: String,
    style: AnsiStyle,
}

fn push_segment(line: &mut Vec<RawSegment>, style: AnsiStyle, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut()
        && last.style.fg == style.fg
        && last.style.bold == style.bold
        && last.style.dim == style.dim
    {
        last.text.push_str(text);
        return;
    }
    line.push(RawSegment {
        text: text.to_owned(),
        style,
    });
}

fn push_char(line: &mut Vec<RawSegment>, style: AnsiStyle, ch: char) {
    if ch == '\t' {
        push_segment(line, style, "    ");
        return;
    }
    if let Some(last) = line.last_mut()
        && last.style.fg == style.fg
        && last.style.bold == style.bold
        && last.style.dim == style.dim
    {
        last.text.push(ch);
        return;
    }
    let mut text = String::new();
    text.push(ch);
    line.push(RawSegment { text, style });
}

fn ansi_basic_color(index: u8, bright: bool, p: &crate::theme::Palette) -> Color {
    let dark = p.dark;
    let color = match index {
        0 => {
            if bright {
                p.text_dim
            } else {
                p.text_muted
            }
        }
        1 => p.error,
        2 => p.git_added,
        3 => p.warning,
        4 => p.accent,
        5 => p.syntax_keyword,
        6 => p.syntax_function,
        7 => p.text,
        _ => p.text,
    };
    if bright && index != 0 {
        let lift = if dark { 0.22 } else { 0.1 };
        color.mix(p.text, lift)
    } else {
        color
    }
}

fn rgb_color(r: u8, g: u8, b: u8) -> Color {
    Color::hex((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
}

fn ansi_256_color(code: u8, p: &crate::theme::Palette) -> Color {
    if code < 8 {
        return ansi_basic_color(code, false, p);
    }
    if code < 16 {
        return ansi_basic_color(code - 8, true, p);
    }
    if code < 232 {
        let n = code - 16;
        let r = n / 36;
        let g = (n % 36) / 6;
        let b = n % 6;
        let scale = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
        return rgb_color(scale(r), scale(g), scale(b));
    }
    let gray = 8 + 10 * (code - 232);
    rgb_color(gray, gray, gray)
}

fn apply_sgr(params: &str, style: &mut AnsiStyle, p: &crate::theme::Palette) {
    if params.is_empty() {
        *style = AnsiStyle::default();
        return;
    }
    let codes: Vec<u16> = params
        .split(';')
        .map(|part| part.parse::<u16>().unwrap_or(0))
        .collect();
    let mut i = 0;
    while i < codes.len() {
        match codes[i] {
            0 => *style = AnsiStyle::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            22 => {
                style.bold = false;
                style.dim = false;
            }
            30..=37 => style.fg = Some(ansi_basic_color((codes[i] - 30) as u8, false, p)),
            39 => style.fg = None,
            90..=97 => style.fg = Some(ansi_basic_color((codes[i] - 90) as u8, true, p)),
            38 => {
                if codes.get(i + 1) == Some(&5)
                    && let Some(&n) = codes.get(i + 2)
                {
                    style.fg = Some(ansi_256_color(n.min(255) as u8, p));
                    i += 2;
                } else if codes.get(i + 1) == Some(&2)
                    && let (Some(&r), Some(&g), Some(&b)) =
                        (codes.get(i + 2), codes.get(i + 3), codes.get(i + 4))
                {
                    style.fg = Some(rgb_color(
                        r.min(255) as u8,
                        g.min(255) as u8,
                        b.min(255) as u8,
                    ));
                    i += 4;
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Shared ANSI/carriage-return lexer for both plain stripping and SGR styling.
fn parse_ansi_segments(raw: &str, palette: Option<&crate::theme::Palette>) -> Vec<Vec<RawSegment>> {
    let bytes = raw.as_bytes();
    let mut lines: Vec<Vec<RawSegment>> = Vec::new();
    let mut current: Vec<RawSegment> = Vec::new();
    let mut style = AnsiStyle::default();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\x1b' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                    let start = i + 2;
                    let mut end = start;
                    while end < bytes.len() && !(0x40..=0x7E).contains(&bytes[end]) {
                        end += 1;
                    }
                    if end < bytes.len() {
                        if bytes[end] == b'm'
                            && let Some(p) = palette
                            && let Ok(params) = std::str::from_utf8(&bytes[start..end])
                        {
                            apply_sgr(params, &mut style, p);
                        }
                        i = end + 1;
                        continue;
                    }
                } else if i + 1 < bytes.len() && bytes[i + 1] == b']' {
                    let mut end = i + 2;
                    while end < bytes.len() {
                        if bytes[end] == b'\x07' {
                            end += 1;
                            break;
                        }
                        if bytes[end] == b'\x1b' && end + 1 < bytes.len() && bytes[end + 1] == b'\\'
                        {
                            end += 2;
                            break;
                        }
                        end += 1;
                    }
                    i = end;
                    continue;
                }
                i += 1;
            }
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    lines.push(std::mem::take(&mut current));
                    i += 2;
                } else {
                    current.clear();
                    i += 1;
                }
            }
            b'\n' => {
                lines.push(std::mem::take(&mut current));
                i += 1;
            }
            _ => {
                if let Some(ch) = raw[i..].chars().next() {
                    if !ch.is_control() {
                        push_char(&mut current, style, ch);
                    }
                    i += ch.len_utf8();
                } else {
                    i += 1;
                }
            }
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Strips ANSI escape sequences and resolves `\r` progress overwrites for plain-text copy/export.
pub(crate) fn strip_ansi(raw: &str) -> String {
    let lines = parse_ansi_segments(raw, None);
    let mut out = String::with_capacity(raw.len());
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        for seg in line {
            out.push_str(&seg.text);
        }
    }
    out
}

pub(super) fn command_font_size(app: &App) -> f32 {
    (app.fonts.ui * 0.88).round().max(10.0)
}

pub(super) fn command_line_height(size: f32) -> f32 {
    (size * 1.5).round().max(18.0)
}

pub(super) fn mono_font(size: f32, bold: bool) -> Font {
    let f = Font::mono(size);
    if bold { f.bold() } else { f }
}

fn wrap_colored_chars(
    frame: &mut Frame<'_>,
    size: f32,
    room: f32,
    chars: &[char],
    styles: &[(Color, bool)],
) -> Vec<StyledLine> {
    let widths = frame.advances_faux(AgentFont::Mono, Faux::default(), size, chars);
    let mut lines = Vec::new();
    let mut line_text = String::new();
    let mut line_advances = Vec::new();
    let mut runs: Vec<StyledRun> = Vec::new();
    let mut pen = 0.0f32;

    let flush_line = |lines: &mut Vec<StyledLine>,
                      line_text: &mut String,
                      line_advances: &mut Vec<f32>,
                      runs: &mut Vec<StyledRun>| {
        lines.push(StyledLine {
            text: std::mem::take(line_text),
            advances: std::mem::take(line_advances).into(),
            runs: std::mem::take(runs),
        });
    };

    for (i, &ch) in chars.iter().enumerate() {
        let w = widths[i];
        if pen + w > room && pen > 0.0 {
            flush_line(&mut lines, &mut line_text, &mut line_advances, &mut runs);
            pen = 0.0;
        }
        let (color, bold) = styles[i];
        if let Some(last) = runs
            .last_mut()
            .filter(|run| run.color == color && run.bold == bold)
        {
            last.text.push(ch);
            last.width += w;
        } else {
            let mut text = String::new();
            text.push(ch);
            runs.push(StyledRun {
                text,
                color,
                bold,
                width: w,
            });
        }
        line_text.push(ch);
        line_advances.push(w);
        pen += w;
    }
    flush_line(&mut lines, &mut line_text, &mut line_advances, &mut runs);
    lines
}

/// Highlights and wraps a shell command into monospace styled lines.
///
/// Reused by both expanded command cards and the structured command approval dialog.
pub(super) fn highlight_shell_lines(
    frame: &mut Frame<'_>,
    app: &App,
    text: &str,
    room: f32,
    size: f32,
) -> Vec<StyledLine> {
    let room = room.max(size);
    let trimmed = text.trim_end_matches(['\r', '\n']);
    let language = winc_syntax::fence("sh");
    let tokens = language.map_or_else(Vec::new, |l| winc_syntax::highlight_block(l, trimmed));
    let mut out = Vec::new();
    for (n, raw_line) in trimmed.split('\n').enumerate() {
        let raw_line = raw_line.trim_end_matches('\r');
        let chars: Vec<char> = raw_line
            .chars()
            .map(|c| if c == '\t' { ' ' } else { c })
            .collect();
        let mut styles = vec![(app.palette.text, false); chars.len()];
        if let Some(line_tokens) = tokens.get(n) {
            for token in line_tokens {
                let color = app.palette.token(token.kind);
                for slot in &mut styles[token.start.min(chars.len())..token.end.min(chars.len())] {
                    slot.0 = color;
                }
            }
        }
        out.extend(wrap_colored_chars(frame, size, room, &chars, &styles));
    }
    if out.is_empty() {
        out.push(StyledLine {
            text: String::new(),
            advances: Arc::default(),
            runs: Vec::new(),
        });
    }
    out
}

fn parse_and_wrap_output(
    frame: &mut Frame<'_>,
    app: &App,
    raw: &str,
    room: f32,
    size: f32,
) -> Vec<StyledLine> {
    let room = room.max(size);
    let segments = parse_ansi_segments(raw, Some(&app.palette));
    let mut out = Vec::new();
    for line in segments {
        let mut chars = Vec::new();
        let mut styles = Vec::new();
        for seg in line {
            let color = seg.style.resolved_color(&app.palette);
            for ch in seg.text.chars() {
                chars.push(ch);
                styles.push((color, seg.style.bold));
            }
        }
        out.extend(wrap_colored_chars(frame, size, room, &chars, &styles));
    }
    out
}

pub(super) fn format_duration(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let total = ms / 1_000;
        format!("{}m{:02}s", total / 60, total % 60)
    }
}

pub(super) fn relative_cwd(root: Option<&Path>, cwd: Option<&Path>) -> Option<String> {
    let cwd = cwd?;
    if let Some(root) = root
        && let Ok(rel) = cwd.strip_prefix(root)
    {
        let text = rel.display().to_string();
        return Some(if text.is_empty() {
            ".".to_owned()
        } else {
            text
        });
    }
    Some(cwd.display().to_string())
}

pub(super) fn layout(frame: &mut Frame<'_>, app: &App, card: &Card, width: f32) -> CommandBody {
    let font_size = command_font_size(app);
    let line_h = command_line_height(font_size);
    let live_tail = card.command_live_tail();
    let prompt_w = frame
        .measure_compat(AgentFont::Mono, font_size, "$ ")
        .ceil();

    if live_tail {
        let inner_w = (width - BOX_PAD_X * 2.0).max(font_size);
        let mut output_lines =
            parse_and_wrap_output(frame, app, &card.item.output, inner_w, font_size);
        let total_output_lines = output_lines.len();
        if output_lines.len() > LIVE_TAIL_MAX_LINES {
            let drop = output_lines.len() - LIVE_TAIL_MAX_LINES;
            output_lines.drain(..drop);
        }
        let output_viewport_h = BOX_PAD_Y * 2.0 + output_lines.len().max(1) as f32 * line_h;
        return CommandBody {
            live_tail: true,
            font_size,
            line_h,
            prompt_w,
            cmd_box_h: 0.0,
            command_lines: Vec::new(),
            total_output_lines,
            has_output: true,
            has_footer: false,
            output_box_h: output_viewport_h,
            output_viewport_h,
            output_max_scroll: 0.0,
            output_lines,
            height: output_viewport_h,
        };
    }

    let cmd_room = (width - BOX_PAD_X * 2.0 - prompt_w).max(font_size);
    let command_lines = highlight_shell_lines(frame, app, &card.item.text, cmd_room, font_size);
    let cmd_box_h = SUB_HEADER_H + BOX_PAD_Y * 2.0 + command_lines.len().max(1) as f32 * line_h;

    if card.item.output.is_empty() {
        return CommandBody {
            live_tail: false,
            font_size,
            line_h,
            prompt_w,
            cmd_box_h,
            command_lines,
            total_output_lines: 0,
            has_output: false,
            has_footer: false,
            output_box_h: 0.0,
            output_viewport_h: 0.0,
            output_max_scroll: 0.0,
            output_lines: Vec::new(),
            height: cmd_box_h,
        };
    }

    let out_room = (width - BOX_PAD_X * 2.0 - 6.0).max(font_size);
    let output_lines = parse_and_wrap_output(frame, app, &card.item.output, out_room, font_size);
    let total_output_lines = output_lines.len();
    let visible_lines = if card.show_all_output {
        total_output_lines
    } else {
        total_output_lines.min(EXPANDED_OUTPUT_MAX_LINES)
    };
    let output_viewport_h = BOX_PAD_Y * 2.0 + visible_lines.max(1) as f32 * line_h;
    let output_content_h = BOX_PAD_Y * 2.0 + total_output_lines.max(1) as f32 * line_h;
    let output_max_scroll = (output_content_h - output_viewport_h).max(0.0);
    let has_footer = total_output_lines > EXPANDED_OUTPUT_MAX_LINES;
    let output_box_h = SUB_HEADER_H + output_viewport_h + if has_footer { FOOTER_H } else { 0.0 };

    CommandBody {
        live_tail: false,
        font_size,
        line_h,
        prompt_w,
        cmd_box_h,
        command_lines,
        total_output_lines,
        has_output: true,
        has_footer,
        output_box_h,
        output_viewport_h,
        output_max_scroll,
        output_lines,
        height: cmd_box_h + BOX_GAP + output_box_h,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_chip_button(
    actions: &mut Actions<'_, '_, '_>,
    rect: Rect,
    clip: Rect,
    label: &str,
    hit: Hit,
    copied: bool,
    with_copy_icon: bool,
) {
    let hit_rect = rect.intersect(clip);
    if hit_rect.w <= 0.0 || hit_rect.h <= 0.0 {
        return;
    }
    let p = actions.app.palette.clone();
    let (mx, my) = actions.app.mouse();
    let hovered = actions.app.cursor_inside() && hit_rect.contains(mx, my);
    if hovered {
        actions
            .frame
            .rect_clipped_compat(rect, p.hover, RADIUS_ROW, clip);
    }
    let color = if hovered || copied {
        p.text
    } else {
        p.text_muted
    };
    let cy = center(rect).1;
    let text_x = if copied {
        icons::done(actions.frame, (rect.x + 8.5, cy), p.git_added, hit_rect);
        rect.x + 17.0
    } else if with_copy_icon {
        draw_copy_icon(actions.frame, (rect.x + 8.5, cy), color, hit_rect);
        rect.x + 17.0
    } else {
        rect.x + 6.0
    };
    let text_w = (rect.right() - text_x - 4.0).max(0.0);
    if text_w > 2.0 {
        let shown = ellipsize(actions.frame, label, actions.app.fonts.ui_small, text_w);
        ui_text_small(
            actions.frame,
            actions.app,
            text_x,
            rect,
            &shown,
            color,
            rect.intersect(clip),
        );
    }
    actions.hits.push((hit_rect, hit));
}

#[allow(clippy::too_many_arguments)]
fn draw_styled_line_runs(
    frame: &mut Frame<'_>,
    font_size: f32,
    line_h: f32,
    x: f32,
    y: f32,
    line: &StyledLine,
    clip: Rect,
) {
    let metrics = frame.metrics_compat(AgentFont::Mono, font_size);
    let baseline = y + (line_h - metrics.ascent - metrics.descent) / 2.0 + metrics.ascent;
    let mut pen = x;
    for run in &line.runs {
        frame.text(
            mono_font(font_size, run.bold),
            (pen, baseline),
            &run.text,
            run.color,
            clip,
        );
        pen += run.width;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_command_strip(
    actions: &mut Actions<'_, '_, '_>,
    body: &CommandBody,
    box_rect: Rect,
    clip: Rect,
    card: &Card,
    ordinal: usize,
    workspace_root: Option<&Path>,
    copied: Option<&CopiedTarget>,
    text: &mut SelectionPaint,
) {
    let p = actions.app.palette.clone();
    let header_bg = p.text.alpha(if p.dark { 0.045 } else { 0.035 });
    let header_rect = Rect::new(
        box_rect.x + 1.0,
        box_rect.y + 1.0,
        (box_rect.w - 2.0).max(0.0),
        SUB_HEADER_H - 1.0,
    );
    surface(
        actions.frame,
        box_rect,
        p.editor_bg,
        p.border.alpha(0.65),
        BOX_RADIUS,
        clip,
    );
    actions.frame.rect_corners_compat(
        header_rect,
        header_bg,
        [BOX_RADIUS - 1.0, BOX_RADIUS - 1.0, 0.0, 0.0],
        clip,
    );
    actions.frame.rect_clipped_compat(
        Rect::new(
            box_rect.x + 1.0,
            box_rect.y + SUB_HEADER_H,
            (box_rect.w - 2.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.45),
        0.0,
        clip,
    );

    let cmd_copied = matches!(copied, Some(CopiedTarget::Command(id)) if *id == ordinal);
    let copy_label = if cmd_copied {
        t!("agent-copied")
    } else {
        t!("agent-copy-command")
    };
    let btn_h = 17.0;
    let btn_y = box_rect.y + (SUB_HEADER_H - btn_h) / 2.0;
    let copy_w = (actions
        .frame
        .measure_compat(AgentFont::Ui, actions.app.fonts.ui_small, copy_label)
        .ceil()
        + 24.0)
        .min((box_rect.w - 12.0).max(0.0));
    let mut right = box_rect.right() - 5.0;
    let copy_rect = Rect::new(right - copy_w, btn_y, copy_w, btn_h);
    draw_chip_button(
        actions,
        copy_rect,
        clip,
        copy_label,
        Hit::CopyCommand(ordinal),
        cmd_copied,
        true,
    );
    right = copy_rect.x - 4.0;

    if actions.app.terminal_enabled() {
        let run_label = t!("agent-run-terminal");
        let run_w = actions
            .frame
            .measure_compat(AgentFont::Ui, actions.app.fonts.ui_small, run_label)
            .ceil()
            + 12.0;
        if right - run_w > box_rect.x + 12.0 {
            let run_rect = Rect::new(right - run_w, btn_y, run_w, btn_h);
            draw_chip_button(
                actions,
                run_rect,
                clip,
                run_label,
                Hit::RunCommand(ordinal),
                false,
                false,
            );
            right = run_rect.x - 6.0;
        }
    }

    if let Some(cwd) = relative_cwd(workspace_root, card.item.cwd.as_deref()) {
        let cwd_room = (right - (box_rect.x + BOX_PAD_X)).max(0.0);
        if cwd_room > 24.0 {
            let shown = ellipsize(actions.frame, &cwd, actions.app.fonts.ui_small, cwd_room);
            let cwd_rect = Rect::new(box_rect.x + BOX_PAD_X, box_rect.y, cwd_room, SUB_HEADER_H);
            ui_text_small(
                actions.frame,
                actions.app,
                cwd_rect.x,
                cwd_rect,
                &shown,
                p.text_muted,
                cwd_rect.intersect(clip),
            );
        }
    }

    let body_clip = Rect::new(
        box_rect.x,
        box_rect.y + SUB_HEADER_H,
        box_rect.w,
        (box_rect.h - SUB_HEADER_H).max(0.0),
    )
    .intersect(clip);
    if body_clip.w <= 0.0 || body_clip.h <= 0.0 {
        return;
    }
    let metrics = actions
        .frame
        .metrics_compat(AgentFont::Mono, body.font_size);
    let line_top = box_rect.y + SUB_HEADER_H + BOX_PAD_Y;
    for (section, line) in body.command_lines.iter().enumerate() {
        let ly = line_top + section as f32 * body.line_h;
        if ly >= body_clip.bottom() || ly + body.line_h <= body_clip.y {
            continue;
        }
        if section == 0 {
            let baseline =
                ly + (body.line_h - metrics.ascent - metrics.descent) / 2.0 + metrics.ascent;
            actions.frame.text(
                mono_font(body.font_size, false),
                (box_rect.x + BOX_PAD_X, baseline),
                "$ ",
                p.text_dim,
                body_clip,
            );
        }
        let lx = box_rect.x + BOX_PAD_X + body.prompt_w;
        let sel_rect = Rect::new(
            lx,
            ly,
            (box_rect.right() - lx - BOX_PAD_X).max(0.0),
            body.line_h,
        );
        text.run(
            actions.frame,
            actions.app,
            section,
            0,
            lx,
            sel_rect,
            body_clip,
            line.advances.clone(),
            &line.text,
            line.text.chars().count(),
        );
        draw_styled_line_runs(
            actions.frame,
            body.font_size,
            body.line_h,
            lx,
            ly,
            line,
            body_clip,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    actions: &mut Actions<'_, '_, '_>,
    body: &CommandBody,
    x: f32,
    top: f32,
    width: f32,
    clip: Rect,
    card: &Card,
    ordinal: usize,
    workspace_root: Option<&Path>,
    copied: Option<&CopiedTarget>,
    text: &mut SelectionPaint,
    command_scroll_hits: &mut Vec<(Rect, usize)>,
) {
    let p = actions.app.palette.clone();
    let term_bg = p
        .editor_bg
        .mix(Color::hex(0x000000), if p.dark { 0.14 } else { 0.03 });
    let failed = card.command_failed();
    let term_border = if failed {
        p.error.alpha(0.5)
    } else {
        p.border.alpha(0.65)
    };

    if !body.live_tail {
        let cmd_rect = Rect::new(x, top, width, body.cmd_box_h);
        draw_command_strip(
            actions,
            body,
            cmd_rect,
            clip,
            card,
            ordinal,
            workspace_root,
            copied,
            text,
        );
    }

    if !body.has_output {
        return;
    }

    let out_top = if body.live_tail {
        top
    } else {
        top + body.cmd_box_h + BOX_GAP
    };
    let out_rect = Rect::new(x, out_top, width, body.output_box_h);
    surface(
        actions.frame,
        out_rect,
        term_bg,
        term_border,
        BOX_RADIUS,
        clip,
    );

    let sub_header = if body.live_tail { 0.0 } else { SUB_HEADER_H };
    if !body.live_tail {
        let header_bg = p.text.alpha(if p.dark { 0.045 } else { 0.035 });
        let header_rect = Rect::new(
            out_rect.x + 1.0,
            out_rect.y + 1.0,
            (out_rect.w - 2.0).max(0.0),
            SUB_HEADER_H - 1.0,
        );
        actions.frame.rect_corners_compat(
            header_rect,
            header_bg,
            [BOX_RADIUS - 1.0, BOX_RADIUS - 1.0, 0.0, 0.0],
            clip,
        );
        actions.frame.rect_clipped_compat(
            Rect::new(
                out_rect.x + 1.0,
                out_rect.y + SUB_HEADER_H,
                (out_rect.w - 2.0).max(0.0),
                1.0,
            ),
            p.border.alpha(0.45),
            0.0,
            clip,
        );

        let btn_h = 17.0;
        let btn_y = out_rect.y + (SUB_HEADER_H - btn_h) / 2.0;
        let mut right = out_rect.right() - 5.0;

        let open_label = t!("agent-open-output");
        let open_w = actions
            .frame
            .measure_compat(AgentFont::Ui, actions.app.fonts.ui_small, open_label)
            .ceil()
            + 12.0;
        let open_rect = Rect::new(right - open_w, btn_y, open_w, btn_h);
        draw_chip_button(
            actions,
            open_rect,
            clip,
            open_label,
            Hit::OpenCommandOutput(ordinal),
            false,
            false,
        );
        right = open_rect.x - 4.0;

        let out_copied = matches!(copied, Some(CopiedTarget::CommandOutput(id)) if *id == ordinal);
        let copy_label = if out_copied {
            t!("agent-copied")
        } else {
            t!("agent-copy-output")
        };
        let copy_w = actions
            .frame
            .measure_compat(AgentFont::Ui, actions.app.fonts.ui_small, copy_label)
            .ceil()
            + 24.0;
        if right - copy_w > out_rect.x + 12.0 {
            let copy_rect = Rect::new(right - copy_w, btn_y, copy_w, btn_h);
            draw_chip_button(
                actions,
                copy_rect,
                clip,
                copy_label,
                Hit::CopyCommandOutput(ordinal),
                out_copied,
                true,
            );
            right = copy_rect.x - 6.0;
        }

        let lines_text = t!("agent-command-lines", count = body.total_output_lines);
        let summary = format!("{} · {lines_text}", t!("agent-command-output"));
        let sum_room = (right - (out_rect.x + BOX_PAD_X)).max(0.0);
        if sum_room > 20.0 {
            let shown = ellipsize(
                actions.frame,
                &summary,
                actions.app.fonts.ui_small,
                sum_room,
            );
            let title_rect = Rect::new(out_rect.x + BOX_PAD_X, out_rect.y, sum_room, SUB_HEADER_H);
            ui_text_small(
                actions.frame,
                actions.app,
                title_rect.x,
                title_rect,
                &shown,
                p.text_muted,
                title_rect.intersect(clip),
            );
        }
    }

    let vp_rect = Rect::new(
        out_rect.x + 1.0,
        out_rect.y + sub_header,
        (out_rect.w - 2.0).max(0.0),
        body.output_viewport_h,
    );
    let vp_clip = vp_rect.intersect(clip);
    let scroll = if card.output_follow {
        body.output_max_scroll
    } else {
        card.output_scroll.clamp(0.0, body.output_max_scroll)
    };
    if vp_clip.w > 0.0 && vp_clip.h > 0.0 {
        if body.output_max_scroll > 0.0 {
            command_scroll_hits.push((vp_clip, ordinal));
        }
        let section_base = body.command_lines.len();
        let line_top = vp_rect.y + BOX_PAD_Y - scroll;
        let first = ((vp_clip.y - line_top) / body.line_h).floor().max(0.0) as usize;
        let lx = vp_rect.x + BOX_PAD_X - 1.0;
        let (mx, my) = actions.app.mouse();
        let metrics = actions
            .frame
            .metrics_compat(AgentFont::Mono, body.font_size);

        for (i, line) in body.output_lines.iter().enumerate().skip(first) {
            let ly = line_top + i as f32 * body.line_h;
            if ly >= vp_clip.bottom() {
                break;
            }
            let sel_rect = Rect::new(
                lx,
                ly,
                (vp_rect.right() - lx - BOX_PAD_X).max(0.0),
                body.line_h,
            );
            text.run(
                actions.frame,
                actions.app,
                section_base + i,
                0,
                lx,
                sel_rect,
                vp_clip,
                line.advances.clone(),
                &line.text,
                line.text.chars().count(),
            );
            draw_styled_line_runs(
                actions.frame,
                body.font_size,
                body.line_h,
                lx,
                ly,
                line,
                vp_clip,
            );
            let baseline =
                ly + (body.line_h - metrics.ascent - metrics.descent) / 2.0 + metrics.ascent;
            let mono = mono_font(body.font_size, false);
            for word in line.text.split_whitespace() {
                if let Some(hit) = link_hit(word, false) {
                    let index = word.as_ptr() as usize - line.text.as_ptr() as usize;
                    let dx = actions.frame.measure(mono, &line.text[..index]);
                    let w = actions.frame.measure(mono, word);
                    let link_rect =
                        Rect::new(lx + dx, baseline - body.font_size, w, body.font_size + 3.0)
                            .intersect(vp_clip);
                    if link_rect.w > 0.0 && link_rect.h > 0.0 {
                        if actions.app.cursor_inside() && link_rect.contains(mx, my) {
                            actions.frame.rect_clipped_compat(
                                Rect::new(link_rect.x, baseline + 2.0, link_rect.w, 1.0),
                                p.accent.alpha(0.75),
                                0.0,
                                vp_clip,
                            );
                        }
                        actions.hits.push((link_rect, hit));
                    }
                }
            }
        }

        if body.output_max_scroll > 0.0 {
            let content_h = body.output_viewport_h + body.output_max_scroll;
            let thumb_h = (vp_rect.h * vp_rect.h / content_h).max(16.0).min(vp_rect.h);
            let fraction = (scroll / body.output_max_scroll).clamp(0.0, 1.0);
            let thumb_y = vp_rect.y + 2.0 + (vp_rect.h - 4.0 - thumb_h).max(0.0) * fraction;
            actions.frame.rect_clipped_compat(
                Rect::new(vp_rect.right() - 4.0, thumb_y, 3.0, thumb_h),
                p.border.alpha(0.7),
                1.5,
                vp_clip,
            );
        }
    }

    if body.has_footer {
        let footer_y = out_rect.bottom() - FOOTER_H;
        actions.frame.rect_clipped_compat(
            Rect::new(out_rect.x + 1.0, footer_y, (out_rect.w - 2.0).max(0.0), 1.0),
            p.border.alpha(0.45),
            0.0,
            clip,
        );
        let label = if card.show_all_output {
            t!("agent-command-collapse-output").to_owned()
        } else {
            t!("agent-command-show-all", count = body.total_output_lines)
        };
        let footer_rect = Rect::new(
            out_rect.x + BOX_PAD_X,
            footer_y + 2.0,
            (out_rect.w - BOX_PAD_X * 2.0).max(0.0),
            FOOTER_H - 4.0,
        );
        draw_chip_button(
            actions,
            footer_rect,
            clip,
            &label,
            Hit::ToggleCommandFull(ordinal),
            false,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_sgr_osc_and_resolves_carriage_returns() {
        assert_eq!(
            strip_ansi("\x1b[32mCompiling\x1b[0m crate\r\nDone"),
            "Compiling crate\nDone"
        );
        assert_eq!(
            strip_ansi("Progress 10%\rProgress 50%\rProgress 100%"),
            "Progress 100%"
        );
        assert_eq!(strip_ansi("\x1b]0;title\x07ok\x1b[K"), "ok");
    }

    #[test]
    fn ansi_segments_map_sgr_colors_to_palette() {
        let p = &crate::theme::DARK;
        let lines = parse_ansi_segments("\x1b[1;31merror\x1b[0m normal \x1b[32mok\x1b[0m", Some(p));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0][0].text, "error");
        assert_eq!(lines[0][0].style.fg, Some(p.error));
        assert!(lines[0][0].style.bold);
        assert_eq!(lines[0][1].text, " normal ");
        assert_eq!(lines[0][1].style.fg, None);
        assert_eq!(lines[0][2].text, "ok");
        assert_eq!(lines[0][2].style.fg, Some(p.git_added));
    }

    #[test]
    fn format_duration_covers_ms_seconds_and_minutes() {
        assert_eq!(format_duration(420), "420ms");
        assert_eq!(format_duration(1400), "1.4s");
        assert_eq!(format_duration(72_000), "1m12s");
    }
}
