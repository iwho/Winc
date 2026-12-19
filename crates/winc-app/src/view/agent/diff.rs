//! Structured unified diff rendering for Agent `ItemKind::FileChange` cards
//! and `ApprovalKind::Files` approval prompts.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cpui_render::{Frame, Rect};
use winc_agent::LineChanges;

use super::command::{command_font_size, command_line_height, mono_font};
use super::*;

pub(super) const EXPANDED_DIFF_MAX_LINES: usize = 80;
const BOX_RADIUS: f32 = 5.0;
const HEADER_H: f32 = 24.0;
const FILE_GAP: f32 = 6.0;
const FOOTER_H: f32 = 22.0;
const BAR_W: f32 = 2.0;
const PAD_X: f32 = 6.0;
const MARK_W: f32 = 10.0;
const BADGE_GAP: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiffLineKind {
    Hunk,
    Added,
    Removed,
    Context,
    Meta,
}

#[derive(Clone, Debug)]
pub(super) struct RawDiffLine {
    pub(super) kind: DiffLineKind,
    pub(super) old_no: Option<u32>,
    pub(super) new_no: Option<u32>,
    pub(super) text: String,
}

#[derive(Clone, Debug)]
pub(super) struct RawDiffFile {
    pub(super) path: String,
    pub(super) stats: Option<LineChanges>,
    pub(super) lines: Vec<RawDiffLine>,
}

pub(super) struct DiffLine {
    kind: DiffLineKind,
    old_no: Option<u32>,
    new_no: Option<u32>,
    text: String,
    advances: Arc<[f32]>,
}

pub(super) struct DiffFile {
    path: String,
    stats: Option<LineChanges>,
    gutter_w: f32,
    lines: Vec<DiffLine>,
    box_h: f32,
}

pub(super) struct DiffBody {
    files: Vec<DiffFile>,
    font_size: f32,
    line_h: f32,
    total_lines: usize,
    has_footer: bool,
    pub(super) height: f32,
}

impl DiffBody {
    pub(super) fn section_texts(&self) -> impl Iterator<Item = &str> {
        self.files.iter().flat_map(|file| {
            std::iter::once(file.path.as_str()).chain(file.lines.iter().map(|l| l.text.as_str()))
        })
    }
}

/// Parses a multi-file patch string (as emitted by Codex `changes()` or ACP diff blocks)
/// into structured per-file sections with hunk line numbers.
pub(super) fn parse_patch(
    patch: &str,
    files: &[PathBuf],
    file_stats: &[Option<LineChanges>],
) -> Vec<RawDiffFile> {
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    let file_keys: Vec<String> = files
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let mut next_file_idx = 0usize;

    for raw_line in patch.lines() {
        let line = raw_line.trim_end_matches('\r');
        // Exact match against the next known file path emitted right before its diff body.
        if let Some(expected) = file_keys.get(next_file_idx)
            && line == expected.as_str()
        {
            sections.push((expected.clone(), Vec::new()));
            next_file_idx += 1;
            continue;
        }
        // Fallback header detection for arbitrary unified diffs (e.g. file approvals without `files`).
        if file_keys.is_empty()
            && let Some(git_path) = line.strip_prefix("diff --git ")
        {
            let name = git_path
                .rsplit(' ')
                .next()
                .map(|p| p.strip_prefix("b/").unwrap_or(p))
                .unwrap_or(git_path);
            sections.push((name.to_owned(), Vec::new()));
            continue;
        }
        if sections.is_empty() {
            if line.trim().is_empty() {
                continue;
            }
            let fallback_name = file_keys.get(next_file_idx).cloned().unwrap_or_default();
            if !fallback_name.is_empty() {
                next_file_idx += 1;
            }
            sections.push((fallback_name, Vec::new()));
        }
        if let Some((_, body)) = sections.last_mut() {
            body.push(line);
        }
    }

    sections
        .into_iter()
        .enumerate()
        .map(|(idx, (mut path, body))| {
            let mut stat = file_stats.get(idx).copied().flatten();
            // Trim trailing blank separator lines added between concatenated file patches.
            let mut end = body.len();
            while end > 0 && body[end - 1].is_empty() {
                end -= 1;
            }
            let body = &body[..end];
            if path.is_empty() {
                path = body
                    .iter()
                    .find_map(|line| {
                        line.strip_prefix("+++ ")
                            .map(|p| p.strip_prefix("b/").unwrap_or(p).to_owned())
                    })
                    .unwrap_or_default();
            }
            let lines = parse_file_lines(body, stat);
            if stat.is_none() {
                let mut computed = LineChanges::default();
                for line in &lines {
                    match line.kind {
                        DiffLineKind::Added => computed.added += 1,
                        DiffLineKind::Removed => computed.removed += 1,
                        _ => {}
                    }
                }
                if computed.added > 0 || computed.removed > 0 {
                    stat = Some(computed);
                }
            }
            RawDiffFile {
                path,
                stats: stat,
                lines,
            }
        })
        .filter(|file| !file.path.is_empty() || !file.lines.is_empty())
        .collect()
}

/// Parses Codex `ApprovalKind::Files` details (`"{grant_root}\n{reason}\n{patch}"`).
pub(super) fn parse_file_approval(details: &str) -> (String, String, Vec<RawDiffFile>) {
    let mut lines = details.splitn(3, '\n');
    let root = lines.next().unwrap_or_default().trim().to_owned();
    let reason = lines.next().unwrap_or_default().trim().to_owned();
    let patch = lines.next().unwrap_or_default();
    let files = parse_approval_patch(patch);
    (root, reason, files)
}

fn parse_approval_patch(patch: &str) -> Vec<RawDiffFile> {
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    let mut saw_content = false;
    let lines: Vec<&str> = patch.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i].trim_end_matches('\r');
        if let Some(git_path) = line.strip_prefix("diff --git ") {
            let name = git_path
                .rsplit(' ')
                .next()
                .map(|p| p.strip_prefix("b/").unwrap_or(p))
                .unwrap_or(git_path);
            sections.push((name.to_owned(), Vec::new()));
            saw_content = false;
            i += 1;
            continue;
        }
        // In `file_approval`, each change starts with `path\n` followed by `@@ ` / `--- ` / raw diff.
        let looks_like_file_header = (sections.is_empty() || saw_content)
            && !line.is_empty()
            && !line.starts_with(['+', '-', ' ', '@', '\\'])
            && lines.get(i + 1).is_some_and(|next| {
                let next = next.trim_end_matches('\r');
                next.starts_with("@@ ")
                    || next.starts_with("--- ")
                    || next.starts_with("+++ ")
                    || next.starts_with("diff --git ")
            });
        if looks_like_file_header {
            sections.push((line.to_owned(), Vec::new()));
            saw_content = false;
            i += 1;
            continue;
        }
        if sections.is_empty() {
            if line.trim().is_empty() {
                i += 1;
                continue;
            }
            sections.push((String::new(), Vec::new()));
        }
        if line.starts_with(['+', '-', '@', ' ']) {
            saw_content = true;
        }
        if let Some((_, body)) = sections.last_mut() {
            body.push(line);
        }
        i += 1;
    }

    sections
        .into_iter()
        .map(|(mut path, body)| {
            let mut end = body.len();
            while end > 0 && body[end - 1].is_empty() {
                end -= 1;
            }
            let body = &body[..end];
            if path.is_empty() {
                path = body
                    .iter()
                    .find_map(|line| {
                        line.strip_prefix("+++ ")
                            .map(|p| p.strip_prefix("b/").unwrap_or(p).to_owned())
                    })
                    .unwrap_or_default();
            }
            let parsed = parse_file_lines(body, None);
            let mut computed = LineChanges::default();
            for line in &parsed {
                match line.kind {
                    DiffLineKind::Added => computed.added += 1,
                    DiffLineKind::Removed => computed.removed += 1,
                    _ => {}
                }
            }
            let stats = (computed.added > 0 || computed.removed > 0).then_some(computed);
            RawDiffFile {
                path,
                stats,
                lines: parsed,
            }
        })
        .filter(|file| !file.path.is_empty() || !file.lines.is_empty())
        .collect()
}

fn parse_file_lines(raw_lines: &[&str], stat: Option<LineChanges>) -> Vec<RawDiffLine> {
    let has_hunk = raw_lines.iter().any(|line| line.starts_with("@@ "));
    if !has_hunk {
        // Legacy/raw add or delete bodies without unified hunk headers.
        let uniform = match stat {
            Some(LineChanges { added, removed: 0 }) if added > 0 => Some(DiffLineKind::Added),
            Some(LineChanges { added: 0, removed }) if removed > 0 => Some(DiffLineKind::Removed),
            _ => None,
        };
        if let Some(kind) = uniform {
            return raw_lines
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    let expanded = expand_tabs(line);
                    let no = Some((i + 1) as u32);
                    RawDiffLine {
                        kind,
                        old_no: (kind == DiffLineKind::Removed).then_some(no).flatten(),
                        new_no: (kind == DiffLineKind::Added).then_some(no).flatten(),
                        text: expanded,
                    }
                })
                .collect();
        }
    }

    let mut out = Vec::with_capacity(raw_lines.len());
    let mut in_hunk = false;
    let (mut old_no, mut new_no) = (1u32, 1u32);
    for &line in raw_lines {
        if let Some((o, n)) = parse_hunk_header(line) {
            in_hunk = true;
            old_no = o;
            new_no = n;
            out.push(RawDiffLine {
                kind: DiffLineKind::Hunk,
                old_no: None,
                new_no: None,
                text: expand_tabs(line),
            });
            continue;
        }
        if !in_hunk
            && (line.starts_with("--- ")
                || line.starts_with("+++ ")
                || line.starts_with("index ")
                || line.starts_with("new file mode")
                || line.starts_with("deleted file mode"))
        {
            continue;
        }
        if in_hunk {
            if let Some(rest) = line.strip_prefix('+') {
                out.push(RawDiffLine {
                    kind: DiffLineKind::Added,
                    old_no: None,
                    new_no: Some(new_no),
                    text: expand_tabs(rest),
                });
                new_no = new_no.saturating_add(1);
            } else if let Some(rest) = line.strip_prefix('-') {
                out.push(RawDiffLine {
                    kind: DiffLineKind::Removed,
                    old_no: Some(old_no),
                    new_no: None,
                    text: expand_tabs(rest),
                });
                old_no = old_no.saturating_add(1);
            } else if let Some(rest) = line.strip_prefix(' ') {
                out.push(RawDiffLine {
                    kind: DiffLineKind::Context,
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                    text: expand_tabs(rest),
                });
                old_no = old_no.saturating_add(1);
                new_no = new_no.saturating_add(1);
            } else if line.starts_with('\\') {
                out.push(RawDiffLine {
                    kind: DiffLineKind::Meta,
                    old_no: None,
                    new_no: None,
                    text: expand_tabs(line),
                });
            } else {
                in_hunk = false;
                out.push(RawDiffLine {
                    kind: DiffLineKind::Meta,
                    old_no: None,
                    new_no: None,
                    text: expand_tabs(line),
                });
            }
        } else {
            out.push(RawDiffLine {
                kind: DiffLineKind::Meta,
                old_no: None,
                new_no: None,
                text: expand_tabs(line),
            });
        }
    }
    out
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@ ")?;
    let range = rest.split(" @@").next()?;
    let mut parts = range.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse::<u32>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}

fn expand_tabs(text: &str) -> String {
    if text.contains('\t') {
        text.replace('\t', "    ")
    } else {
        text.to_owned()
    }
}

pub(super) fn layout_card(
    frame: &mut Frame<'_>,
    app: &App,
    card: &Card,
    _width: f32,
) -> Option<DiffBody> {
    if card.item.output.is_empty() && card.item.files.is_empty() {
        return None;
    }
    let raw_files = parse_patch(&card.item.output, &card.item.files, &card.item.file_stats);
    if raw_files.is_empty() {
        return None;
    }
    let max_lines = if card.show_all_output {
        usize::MAX
    } else {
        EXPANDED_DIFF_MAX_LINES
    };
    Some(build_body(frame, app, raw_files, max_lines))
}

pub(super) fn layout_files(
    frame: &mut Frame<'_>,
    app: &App,
    raw_files: Vec<RawDiffFile>,
) -> DiffBody {
    build_body(frame, app, raw_files, usize::MAX)
}

fn build_body(
    frame: &mut Frame<'_>,
    app: &App,
    raw_files: Vec<RawDiffFile>,
    max_lines: usize,
) -> DiffBody {
    let font_size = command_font_size(app);
    let line_h = command_line_height(font_size);
    let digit_w = frame
        .measure_compat(AgentFont::Mono, (font_size - 1.0).max(9.0), "0")
        .ceil();
    let total_lines: usize = raw_files.iter().map(|f| f.lines.len()).sum();
    let has_footer = total_lines > EXPANDED_DIFF_MAX_LINES && max_lines != usize::MAX
        || (total_lines > EXPANDED_DIFF_MAX_LINES && max_lines == usize::MAX);
    let mut remaining = max_lines;
    let mut files = Vec::new();
    let mut height = 0.0f32;

    for raw in raw_files {
        let take = raw.lines.len().min(remaining);
        remaining = remaining.saturating_sub(take);
        let max_no = raw
            .lines
            .iter()
            .take(take)
            .filter_map(|l| l.old_no.max(l.new_no))
            .max()
            .unwrap_or(0);
        let digits = if max_no == 0 {
            0
        } else {
            max_no.ilog10() as usize + 1
        }
        .max(if max_no > 0 { 2 } else { 0 });
        let gutter_w = if digits > 0 {
            digits as f32 * digit_w + 8.0
        } else {
            0.0
        };
        let mut lines = Vec::with_capacity(take);
        for line in raw.lines.into_iter().take(take) {
            let chars: Vec<char> = line.text.chars().collect();
            let advances = frame
                .advances_faux(AgentFont::Mono, Faux::default(), font_size, &chars)
                .into();
            lines.push(DiffLine {
                kind: line.kind,
                old_no: line.old_no,
                new_no: line.new_no,
                text: line.text,
                advances,
            });
        }
        let body_h = if lines.is_empty() {
            0.0
        } else {
            lines.len() as f32 * line_h + 4.0
        };
        let box_h = HEADER_H + body_h;
        if !files.is_empty() {
            height += FILE_GAP;
        }
        height += box_h;
        files.push(DiffFile {
            path: raw.path,
            stats: raw.stats,
            gutter_w,
            lines,
            box_h,
        });
        if remaining == 0 {
            break;
        }
    }

    if has_footer {
        height += FILE_GAP + FOOTER_H;
    }
    DiffBody {
        files,
        font_size,
        line_h,
        total_lines,
        has_footer,
        height,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_card(
    actions: &mut Actions<'_, '_, '_>,
    body: &DiffBody,
    x: f32,
    y: f32,
    width: f32,
    clip: Rect,
    card: &Card,
    ordinal: usize,
    workspace_root: Option<&Path>,
    text: &mut SelectionPaint,
) {
    draw_inner(
        actions,
        body,
        x,
        y,
        width,
        clip,
        Some(card),
        Some(ordinal),
        workspace_root,
        Some(text),
    );
}

pub(super) fn draw_files(
    frame: &mut Frame<'_>,
    app: &App,
    body: &DiffBody,
    x: f32,
    y: f32,
    width: f32,
    clip: Rect,
) {
    let mut dummy_hits = Vec::new();
    let mut actions = Actions {
        app,
        frame,
        hits: &mut dummy_hits,
    };
    draw_inner(
        &mut actions,
        body,
        x,
        y,
        width,
        clip,
        None,
        None,
        None,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_inner(
    actions: &mut Actions<'_, '_, '_>,
    body: &DiffBody,
    x: f32,
    y: f32,
    width: f32,
    clip: Rect,
    card: Option<&Card>,
    ordinal: Option<usize>,
    workspace_root: Option<&Path>,
    mut text: Option<&mut SelectionPaint>,
) {
    let p = actions.app.palette.clone();
    let app = actions.app;
    let metrics = actions
        .frame
        .metrics_compat(AgentFont::Mono, body.font_size);
    let num_size = (body.font_size - 1.0).max(9.0);
    let num_metrics = actions.frame.metrics_compat(AgentFont::Mono, num_size);
    let (mx, my) = app.mouse();
    let mut cur_y = y;
    let mut section_idx = 0usize;

    for file in &body.files {
        let box_rect = Rect::new(x, cur_y, width.max(40.0), file.box_h);
        if box_rect.bottom() > clip.y && box_rect.y < clip.bottom() {
            surface(
                actions.frame,
                box_rect,
                p.editor_bg,
                p.border.alpha(0.65),
                BOX_RADIUS,
                clip,
            );
            let head = Rect::new(
                box_rect.x + 1.0,
                box_rect.y + 1.0,
                box_rect.w - 2.0,
                HEADER_H - 1.0,
            );
            let head_clip = head.intersect(clip);
            actions
                .frame
                .rect_clipped_compat(head, p.text.alpha(0.04), 0.0, head_clip);
            if !file.lines.is_empty() {
                actions.frame.rect_clipped_compat(
                    Rect::new(
                        box_rect.x + 1.0,
                        box_rect.y + HEADER_H,
                        box_rect.w - 2.0,
                        1.0,
                    ),
                    p.border.alpha(0.4),
                    0.0,
                    clip,
                );
            }
            let mut right_edge = head.right() - PAD_X;
            if let Some(stat) = file.stats {
                for (count, sign, color) in [
                    (stat.removed, '−', p.git_deleted),
                    (stat.added, '+', p.git_added),
                ] {
                    if count == 0 {
                        continue;
                    }
                    let label = format!("{sign}{count}");
                    let badge_w = actions
                        .frame
                        .measure_compat(AgentFont::Mono, app.fonts.ui_small, &label)
                        .ceil()
                        + 8.0;
                    let badge_x = right_edge - badge_w;
                    if badge_x <= head.x + 40.0 {
                        break;
                    }
                    let badge = Rect::new(badge_x, head.y + 4.0, badge_w, HEADER_H - 9.0);
                    actions.frame.rect_clipped_compat(
                        badge,
                        color.alpha(0.13),
                        RADIUS_ROW,
                        head_clip,
                    );
                    ui_text_small(
                        actions.frame,
                        app,
                        badge.x + 4.0,
                        badge,
                        &label,
                        color,
                        head_clip,
                    );
                    right_edge = badge_x - BADGE_GAP;
                }
            }
            let path_x = head.x + PAD_X;
            let max_path_w = (right_edge - path_x - 4.0).max(0.0);
            let shown_path =
                fit_path_left(actions.frame, &file.path, app.fonts.ui_small, max_path_w);
            let path_rect = Rect::new(path_x, head.y, max_path_w, head.h);
            let link_path = workspace_root.and_then(|root| resolve_diff_path(root, &file.path));
            let hovered = link_path.is_some()
                && app.cursor_inside()
                && path_rect.intersect(head_clip).contains(mx, my);
            let path_color = if hovered { p.accent } else { p.text.alpha(0.9) };
            ui_text_small(
                actions.frame,
                app,
                path_x,
                path_rect,
                &shown_path,
                path_color,
                head_clip,
            );
            if let Some(target) = link_path {
                let hit_rect = path_rect.intersect(head_clip);
                if hit_rect.w > 0.0 && hit_rect.h > 0.0 {
                    actions
                        .hits
                        .push((hit_rect, Hit::Open(Link::from_path(target), false)));
                }
            }
            if let Some(text) = text.as_deref_mut() {
                let path_chars: Vec<char> = file.path.chars().collect();
                let adv: Arc<[f32]> = actions
                    .frame
                    .advances_faux(
                        AgentFont::Ui,
                        Faux::default(),
                        app.fonts.ui_small,
                        &path_chars,
                    )
                    .into();
                text.run(
                    actions.frame,
                    app,
                    section_idx,
                    0,
                    path_x,
                    path_rect,
                    head_clip,
                    adv,
                    &file.path,
                    path_chars.len(),
                );
            }
            section_idx += 1;

            let body_clip = Rect::new(
                box_rect.x + 1.0,
                box_rect.y + HEADER_H + 1.0,
                (box_rect.w - 2.0).max(0.0),
                (box_rect.h - HEADER_H - 2.0).max(0.0),
            )
            .intersect(clip);
            let mut line_y = box_rect.y + HEADER_H + 2.0;
            for line in &file.lines {
                if line_y + body.line_h > body_clip.y && line_y < body_clip.bottom() {
                    let row = Rect::new(box_rect.x + 1.0, line_y, box_rect.w - 2.0, body.line_h);
                    let (bg, bar, marker, mark_color, fg) = match line.kind {
                        DiffLineKind::Added => (
                            Some(p.git_added.alpha(0.14)),
                            Some(p.git_added.alpha(0.75)),
                            '+',
                            p.git_added,
                            p.text,
                        ),
                        DiffLineKind::Removed => (
                            Some(p.git_deleted.alpha(0.14)),
                            Some(p.git_deleted.alpha(0.75)),
                            '−',
                            p.git_deleted,
                            p.text,
                        ),
                        DiffLineKind::Hunk => (
                            Some(p.accent.alpha(0.08)),
                            None,
                            ' ',
                            p.accent,
                            p.accent.alpha(0.9),
                        ),
                        DiffLineKind::Context => (None, None, ' ', p.text_dim, p.text.alpha(0.85)),
                        DiffLineKind::Meta => (None, None, ' ', p.text_dim, p.text_dim),
                    };
                    if let Some(bg) = bg {
                        actions.frame.rect_clipped_compat(row, bg, 0.0, body_clip);
                    }
                    if let Some(bar) = bar {
                        actions.frame.rect_clipped_compat(
                            Rect::new(row.x, row.y, BAR_W, row.h),
                            bar,
                            0.0,
                            body_clip,
                        );
                    }
                    let mut text_x = row.x + PAD_X;
                    if file.gutter_w > 0.0 {
                        if let Some(no) = line.new_no.or(line.old_no) {
                            let label = no.to_string();
                            let w = actions
                                .frame
                                .measure_compat(AgentFont::Mono, num_size, &label)
                                .ceil();
                            let num_base = line_y
                                + (body.line_h - num_metrics.ascent - num_metrics.descent) / 2.0
                                + num_metrics.ascent;
                            actions.frame.text(
                                mono_font(num_size, false),
                                (text_x + file.gutter_w - 6.0 - w, num_base),
                                &label,
                                p.text_dim,
                                body_clip,
                            );
                        }
                        text_x += file.gutter_w;
                    }
                    let baseline = line_y
                        + (body.line_h - metrics.ascent - metrics.descent) / 2.0
                        + metrics.ascent;
                    if marker != ' ' {
                        let mut buf = [0u8; 4];
                        let s = marker.encode_utf8(&mut buf);
                        actions.frame.text(
                            mono_font(body.font_size, true),
                            (text_x, baseline),
                            s,
                            mark_color,
                            body_clip,
                        );
                    }
                    let code_x = text_x
                        + if line.kind == DiffLineKind::Hunk {
                            0.0
                        } else {
                            MARK_W
                        };
                    if let Some(text) = text.as_deref_mut() {
                        text.run(
                            actions.frame,
                            app,
                            section_idx,
                            0,
                            code_x,
                            row,
                            body_clip,
                            line.advances.clone(),
                            &line.text,
                            line.text.chars().count(),
                        );
                    }
                    actions.frame.text(
                        mono_font(body.font_size, line.kind == DiffLineKind::Hunk),
                        (code_x, baseline),
                        &line.text,
                        fg,
                        body_clip,
                    );
                }
                line_y += body.line_h;
                section_idx += 1;
            }
        } else {
            section_idx += 1 + file.lines.len();
        }
        cur_y += file.box_h + FILE_GAP;
    }

    if body.has_footer
        && let (Some(card), Some(ordinal)) = (card, ordinal)
    {
        let label = if card.show_all_output {
            t!("agent-command-collapse-output").to_owned()
        } else {
            t!("agent-command-show-all", count = body.total_lines)
        };
        let footer_rect = Rect::new(x, cur_y, width.max(40.0), FOOTER_H);
        actions.button(
            footer_rect.intersect(clip),
            &label,
            Hit::ToggleCommandFull(ordinal),
            false,
            true,
        );
    }
}

fn fit_path_left(frame: &mut Frame<'_>, path: &str, size: f32, max_w: f32) -> String {
    if max_w <= 0.0 || frame.measure_compat(AgentFont::Ui, size, path) <= max_w {
        return path.to_owned();
    }
    let chars: Vec<char> = path.chars().collect();
    for start in 1..chars.len() {
        let mut candidate = String::with_capacity(path.len());
        candidate.push('…');
        for ch in &chars[start..] {
            candidate.push(*ch);
        }
        if frame.measure_compat(AgentFont::Ui, size, &candidate) <= max_w {
            return candidate;
        }
    }
    "…".to_owned()
}

fn resolve_diff_path(root: &Path, raw: &str) -> Option<PathBuf> {
    let candidate = Path::new(raw);
    let full = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    full.starts_with(root).then_some(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_patch_handles_multi_file_codex_and_raw_add_blocks() {
        let patch = "src/lib.rs\n@@ -1,2 +1,3 @@\n fn a() {}\n-let x = 1;\n+let x = 2;\n+let y = 3;\n\nnew.txt\nhello\nworld\n";
        let files = vec![PathBuf::from("src/lib.rs"), PathBuf::from("new.txt")];
        let stats = vec![
            Some(LineChanges {
                added: 2,
                removed: 1,
            }),
            Some(LineChanges {
                added: 2,
                removed: 0,
            }),
        ];
        let parsed = parse_patch(patch, &files, &stats);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].path, "src/lib.rs");
        assert_eq!(parsed[0].lines.len(), 5);
        assert_eq!(parsed[0].lines[0].kind, DiffLineKind::Hunk);
        assert_eq!(parsed[0].lines[1].old_no, Some(1));
        assert_eq!(parsed[0].lines[2].kind, DiffLineKind::Removed);
        assert_eq!(parsed[0].lines[3].kind, DiffLineKind::Added);
        assert_eq!(parsed[0].lines[3].new_no, Some(2));
        assert_eq!(parsed[1].path, "new.txt");
        assert!(
            parsed[1]
                .lines
                .iter()
                .all(|line| line.kind == DiffLineKind::Added)
        );
    }

    #[test]
    fn parse_file_approval_extracts_root_reason_and_patch() {
        let details = "/workspace\nUpdate lib\nsrc/lib.rs\n@@ -1,1 +1,1 @@\n-old\n+new\n";
        let (root, reason, files) = parse_file_approval(details);
        assert_eq!(root, "/workspace");
        assert_eq!(reason, "Update lib");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/lib.rs");
        assert_eq!(
            files[0].stats,
            Some(LineChanges {
                added: 1,
                removed: 1
            })
        );
    }
}
