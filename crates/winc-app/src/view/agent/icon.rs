//! Agent-only mark used by the panel header.

use std::f32::consts::{FRAC_PI_2, PI};

use cpui_render::{Color, Frame, Rect, Stroke};

const STROKE: f32 = 1.35;

/// Draws a taller Agent mark so the speech outline feels fuller in the title-bar tile.
pub(in crate::view) fn draw_agent_mark(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    color: Color,
    clip: Rect,
) {
    let (left, right) = (cx - 6.5, cx + 6.5);
    let (top, bottom) = (cy - 5.75, cy + 4.25);
    let radius = 1.8;
    let outline = [
        Stroke::Line(left + radius, top, right - radius, top),
        Stroke::Arc(right - radius, top + radius, radius, -FRAC_PI_2, 0.0),
        Stroke::Line(right, top + radius, right, bottom - radius),
        Stroke::Arc(right - radius, bottom - radius, radius, 0.0, FRAC_PI_2),
        Stroke::Line(right - radius, bottom, cx - 3.5, bottom),
        Stroke::Line(cx - 3.5, bottom, left, bottom + 2.75),
        Stroke::Line(left, bottom + 2.75, left, top + radius),
        Stroke::Arc(left + radius, top + radius, radius, -PI, -FRAC_PI_2),
    ];
    frame.stroke(&outline, STROKE, color, clip);

    let (x, y) = (cx, cy - 0.75);
    frame.polygon(
        &[
            (x, y - 3.35),
            (x + 1.0, y - 0.9),
            (x + 3.35, y),
            (x + 1.0, y + 0.9),
            (x, y + 3.35),
            (x - 1.0, y + 0.9),
            (x - 3.35, y),
            (x - 1.0, y - 0.9),
        ],
        color,
        clip,
    );
}

fn speech_outline((cx, cy): (f32, f32)) -> [Stroke; 9] {
    let (left, right) = (cx - 6.5, cx + 6.5);
    let (top, bottom) = (cy - 5.75, cy + 3.75);
    let radius = 1.8;
    let tail_radius = 1.15;
    let tail_angle = 10.0_f32.atan2(2.5);
    let (sin, cos) = tail_angle.sin_cos();
    let tail_x = left + tail_radius;
    let tail_y = bottom + 2.5 - tail_radius * (1.0 + cos) / sin;
    [
        Stroke::Line(left + radius, top, right - radius, top),
        Stroke::Arc(right - radius, top + radius, radius, -FRAC_PI_2, 0.0),
        Stroke::Line(right, top + radius, right, bottom - radius),
        Stroke::Arc(right - radius, bottom - radius, radius, 0.0, FRAC_PI_2),
        Stroke::Line(right - radius, bottom, cx + 3.5, bottom),
        Stroke::Line(
            cx + 3.5,
            bottom,
            tail_x + tail_radius * cos,
            tail_y + tail_radius * sin,
        ),
        Stroke::Arc(tail_x, tail_y, tail_radius, tail_angle, PI),
        Stroke::Line(left, tail_y, left, top + radius),
        Stroke::Arc(left + radius, top + radius, radius, -PI, -FRAC_PI_2),
    ]
}

pub(super) fn draw_follow_up(frame: &mut Frame<'_>, at: (f32, f32), color: Color, clip: Rect) {
    frame.stroke(&speech_outline(at), STROKE, color, clip);
}

/// Draws the new-conversation mark with a plus inside the speech outline.
pub(super) fn draw_new_conversation(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    color: Color,
    clip: Rect,
) {
    draw_follow_up(frame, (cx, cy), color, clip);
    let plus = [
        Stroke::Line(cx - 3.5, cy - 0.75, cx + 3.5, cy - 0.75),
        Stroke::Line(cx, cy - 4.25, cx, cy + 2.75),
    ];
    frame.stroke(&plus, STROKE, color, clip);
}
