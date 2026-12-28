//! Structured task-list layout and rendering for Agent `ItemKind::Plan` cards.

use super::*;

pub(super) const COLLAPSED_MAX_STEPS: usize = 10;
const ICON_COL: f32 = 18.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepStatus {
    Completed,
    InProgress,
    Pending,
    Failed,
}

pub(super) struct PlanRow {
    pub(super) text: String,
    pub(super) advances: std::sync::Arc<[f32]>,
    pub(super) icon: Option<StepStatus>,
    pub(super) tone: Option<StepStatus>,
}

pub(super) struct PlanBody {
    pub(super) rows: Vec<PlanRow>,
    pub(super) completed: usize,
    pub(super) total: usize,
    pub(super) has_in_progress: bool,
    pub(super) hidden_steps: usize,
}

pub(super) fn parse_plan_line(line: &str) -> Option<(StepStatus, &str)> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("- ")
        && let Some((raw_status, raw_content)) = rest.split_once(':')
    {
        let content = raw_content.trim();
        if content.is_empty() {
            return None;
        }
        let status = match raw_status.trim().to_ascii_lowercase().as_str() {
            "completed" | "done" => StepStatus::Completed,
            "in_progress" | "inprogress" | "running" => StepStatus::InProgress,
            "failed" | "cancelled" | "canceled" => StepStatus::Failed,
            "pending" | "todo" => StepStatus::Pending,
            _ => return None,
        };
        return Some((status, content));
    }
    if let Some(content) = trimmed.strip_prefix("✓ ") {
        let content = content.trim();
        return (!content.is_empty()).then_some((StepStatus::Completed, content));
    }
    if let Some(content) = trimmed.strip_prefix("▸ ") {
        let content = content.trim();
        return (!content.is_empty()).then_some((StepStatus::InProgress, content));
    }
    if let Some(content) = trimmed.strip_prefix("○ ") {
        let content = content.trim();
        return (!content.is_empty()).then_some((StepStatus::Pending, content));
    }
    None
}

fn push_wrapped_rows(
    frame: &mut Frame<'_>,
    app: &App,
    rows: &mut Vec<PlanRow>,
    text: &str,
    width: f32,
    first_icon: Option<StepStatus>,
    tone: Option<StepStatus>,
) {
    let wrapped = wrap_text(text, width.max(4.0), |piece| {
        frame.measure_compat(AgentFont::Ui, app.fonts.ui, piece)
    });
    for (idx, part) in wrapped.into_iter().enumerate() {
        let chars: Vec<_> = part.chars().collect();
        let advances = frame
            .advances_faux(AgentFont::Ui, Faux::default(), app.fonts.ui, &chars)
            .into();
        rows.push(PlanRow {
            text: part.to_owned(),
            advances,
            icon: if idx == 0 { first_icon } else { None },
            tone,
        });
    }
}

pub(super) fn visible_step_window(
    steps: &[(StepStatus, &str)],
    expanded: bool,
) -> std::ops::Range<usize> {
    let total = steps.len();
    if expanded || total <= COLLAPSED_MAX_STEPS {
        return 0..total;
    }
    if let Some(active) = steps
        .iter()
        .position(|(status, _)| *status == StepStatus::InProgress)
        && active >= COLLAPSED_MAX_STEPS
    {
        let end = (active + 2).min(total);
        return end.saturating_sub(COLLAPSED_MAX_STEPS)..end;
    }
    0..COLLAPSED_MAX_STEPS
}

pub(super) fn layout(
    frame: &mut Frame<'_>,
    app: &App,
    text: &str,
    width: f32,
    expanded: bool,
) -> Option<PlanBody> {
    let mut prose = Vec::new();
    let mut steps = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(step) = parse_plan_line(trimmed) {
            steps.push(step);
        } else {
            prose.push(trimmed);
        }
    }
    if steps.is_empty() {
        return None;
    }

    let total = steps.len();
    let completed = steps
        .iter()
        .filter(|(status, _)| *status == StepStatus::Completed)
        .count();
    let has_in_progress = steps
        .iter()
        .any(|(status, _)| *status == StepStatus::InProgress);

    let window = visible_step_window(&steps, expanded);
    let hidden_steps = total.saturating_sub(window.len());

    let mut rows = Vec::new();
    for line in prose {
        push_wrapped_rows(frame, app, &mut rows, line, width, None, None);
    }
    let step_width = (width - ICON_COL).max(4.0);
    for &(status, content) in &steps[window] {
        push_wrapped_rows(
            frame,
            app,
            &mut rows,
            content,
            step_width,
            Some(status),
            Some(status),
        );
    }
    if hidden_steps > 0 {
        let more = t!("agent-plan-more", count = hidden_steps);
        push_wrapped_rows(frame, app, &mut rows, &more, width, None, None);
    }

    Some(PlanBody {
        rows,
        completed,
        total,
        has_in_progress,
        hidden_steps,
    })
}

pub(super) fn draw(
    actions: &mut Actions<'_, '_, '_>,
    plan: &PlanBody,
    x: f32,
    row_top: f32,
    clip: Rect,
    text: &mut SelectionPaint,
    card: &Card,
) {
    let app = actions.app;
    let p = app.palette.clone();
    let first = ((clip.y - row_top) / ROW).floor().max(0.0) as usize;
    let total_chars: usize = plan.rows.iter().map(|row| row.text.chars().count()).sum();
    let fade = stream_fade(app, card, total_chars);
    let mut base: usize = plan
        .rows
        .iter()
        .take(first)
        .map(|row| row.text.chars().count())
        .sum();
    for (section, row) in plan.rows.iter().enumerate().skip(first) {
        let y = row_top + section as f32 * ROW;
        if y >= clip.bottom() {
            break;
        }
        let chars = row.text.chars().count();
        let text_x = if row.tone.is_some() { x + ICON_COL } else { x };
        if let Some(status) = row.icon {
            let icon_pos = (x + 7.0, y + ROW * 0.5);
            match status {
                StepStatus::Completed => icons::done(actions.frame, icon_pos, p.git_added, clip),
                StepStatus::InProgress => {
                    let seconds = icons::spin_turn() / winc_theme::SPIN_SPEED;
                    let phase = seconds * std::f32::consts::TAU / 2.4;
                    let opacity = 0.65 + 0.35 * phase.cos();
                    icons::play_solid(actions.frame, icon_pos, p.accent.alpha(opacity), clip);
                }
                StepStatus::Failed => icons::error(actions.frame, icon_pos, p.error, clip),
                StepStatus::Pending => {
                    let (cx, cy, r) = (icon_pos.0, icon_pos.1, 3.0);
                    let ring = [
                        cpui_render::Stroke::Arc(cx, cy, r, 0.0, std::f32::consts::PI),
                        cpui_render::Stroke::Arc(
                            cx,
                            cy,
                            r,
                            std::f32::consts::PI,
                            std::f32::consts::TAU,
                        ),
                    ];
                    actions.frame.stroke(&ring, 1.1, p.text_dim, clip);
                }
            }
        }
        let color = match row.tone {
            Some(StepStatus::InProgress) => p.text,
            Some(StepStatus::Completed) => p.text_muted,
            Some(StepStatus::Failed) => p.error,
            Some(StepStatus::Pending) => p.text.alpha(0.8),
            None => p.text_muted,
        };
        let rect = Rect::new(text_x, y, (clip.right() - text_x).max(0.0), ROW);
        let baseline = ui_baseline(app, rect, app.fonts.ui);
        text.run(
            actions.frame,
            app,
            section,
            0,
            text_x,
            rect,
            clip,
            row.advances.clone(),
            &row.text,
            row.text.trim_end_matches(['\r', '\n']).chars().count(),
        );
        draw_stream_text(
            actions.frame,
            font(AgentFont::Ui, app.fonts.ui, Faux::default()),
            text_x,
            baseline,
            &row.text,
            base,
            &row.advances,
            color,
            clip,
            fade,
        );
        base += chars;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_fade_only_dimensions_the_newest_tail() {
        let fade = StreamFade {
            total_chars: 100,
            strength: 1.0,
        };
        let start = 100 - STREAM_FADE_CHARS;
        assert_eq!(fade.alpha(0), 1.0);
        assert_eq!(fade.alpha(start - 1), 1.0);
        assert!(fade.alpha(start) < 1.0);
        assert!(fade.alpha(start + 12) < fade.alpha(start));
        assert!((fade.alpha(99) - 0.35).abs() < f32::EPSILON);
        // 强度随停笔时间衰减，最终尾巴完全展开。
        let settled = StreamFade {
            total_chars: 100,
            strength: 0.5,
        };
        assert!((settled.alpha(99) - 0.675).abs() < f32::EPSILON);
        let solid = StreamFade {
            total_chars: 100,
            strength: 0.0,
        };
        assert_eq!(solid.alpha(99), 1.0);
        assert!(std::mem::size_of::<StreamFade>() <= std::mem::size_of::<(usize, f32)>());
    }

    #[test]
    fn parses_acp_and_codex_plan_lines_and_ignores_free_prose() {
        assert_eq!(
            parse_plan_line("- completed: Inspect repository"),
            Some((StepStatus::Completed, "Inspect repository"))
        );
        assert_eq!(
            parse_plan_line("- in_progress: Run tests"),
            Some((StepStatus::InProgress, "Run tests"))
        );
        assert_eq!(
            parse_plan_line("- pending: Final review"),
            Some((StepStatus::Pending, "Final review"))
        );
        assert_eq!(
            parse_plan_line("- failed: Lint failed"),
            Some((StepStatus::Failed, "Lint failed"))
        );
        assert_eq!(
            parse_plan_line("▸ Updating view"),
            Some((StepStatus::InProgress, "Updating view"))
        );
        assert_eq!(
            parse_plan_line("✓ Done step"),
            Some((StepStatus::Completed, "Done step"))
        );
        assert_eq!(
            parse_plan_line("○ Next step"),
            Some((StepStatus::Pending, "Next step"))
        );
        assert!(parse_plan_line("Plain plan paragraph without steps").is_none());
    }

    #[test]
    fn visible_step_window_keeps_active_step_visible_when_long() {
        let mut steps = Vec::new();
        for i in 0..14 {
            let status = if i < 11 {
                StepStatus::Completed
            } else if i == 11 {
                StepStatus::InProgress
            } else {
                StepStatus::Pending
            };
            steps.push((status, "step"));
        }
        assert_eq!(visible_step_window(&steps, false), 3..13);
        assert_eq!(visible_step_window(&steps, true), 0..14);
        assert_eq!(visible_step_window(&steps[..8], false), 0..8);
    }
}
