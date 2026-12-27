use super::{FRAC_PI_2, GLYPH_STROKE, PI, RING, RING_STROKE, STROKE};
use cpui_render::{Color, Frame, Rect, Stroke};

/// Bot mark, using the same stroke and size as the tools segments.
pub fn bot(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let outline = [
        Stroke::Line(cx - 6.0, cy - 4.0, cx + 6.0, cy - 4.0),
        Stroke::Line(cx + 6.0, cy - 4.0, cx + 6.0, cy + 5.0),
        Stroke::Line(cx + 6.0, cy + 5.0, cx - 6.0, cy + 5.0),
        Stroke::Line(cx - 6.0, cy + 5.0, cx - 6.0, cy - 4.0),
        Stroke::Line(cx, cy - 4.0, cx, cy - 7.0),
        Stroke::Line(cx - 3.0, cy, cx - 3.0, cy + 1.0),
        Stroke::Line(cx + 3.0, cy, cx + 3.0, cy + 1.0),
    ];
    frame.stroke(&outline, STROKE, color, clip);
}

/// Draws the Agent mark: a rounded speech outline with a four-point star.
pub fn codex(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let (left, right) = (cx - 6.5, cx + 6.5);
    let (top, bottom) = (cy - 5.0, cy + 3.5);
    let radius = 1.75;
    let outline = [
        Stroke::Line(left + radius, top, right - radius, top),
        Stroke::Arc(right - radius, top + radius, radius, -FRAC_PI_2, 0.0),
        Stroke::Line(right, top + radius, right, bottom - radius),
        Stroke::Arc(right - radius, bottom - radius, radius, 0.0, FRAC_PI_2),
        Stroke::Line(right - radius, bottom, cx - 3.5, bottom),
        Stroke::Line(cx - 3.5, bottom, left, bottom + 2.5),
        Stroke::Line(left, bottom + 2.5, left, top + radius),
        Stroke::Arc(left + radius, top + radius, radius, -PI, -FRAC_PI_2),
    ];
    frame.stroke(&outline, STROKE, color, clip);
    let (x, y) = (cx, cy - 0.75);
    frame.polygon(
        &[
            (x, y - 3.0),
            (x + 0.9, y - 0.8),
            (x + 3.0, y),
            (x + 0.9, y + 0.8),
            (x, y + 3.0),
            (x - 0.9, y + 0.8),
            (x - 3.0, y),
            (x - 0.9, y - 0.8),
        ],
        color,
        clip,
    );
}

/// Draws a clock.
pub fn clock(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let shapes = [
        Stroke::Arc(cx, cy, RING, -PI, PI),
        Stroke::Line(cx, cy - 3.0, cx, cy),
        Stroke::Line(cx, cy, cx + 2.0, cy + 1.5),
    ];
    frame.stroke(&shapes, RING_STROKE, color, clip);
}

/// Draws a shield with a plus sign.
pub fn shield_plus(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let edges = [
        Stroke::Line(cx, cy - 5.5, cx + 4.5, cy - 3.5),
        Stroke::Line(cx + 4.5, cy - 3.5, cx + 4.0, cy + 1.5),
        Stroke::Line(cx + 4.0, cy + 1.5, cx, cy + 5.5),
        Stroke::Line(cx, cy + 5.5, cx - 4.0, cy + 1.5),
        Stroke::Line(cx - 4.0, cy + 1.5, cx - 4.5, cy - 3.5),
        Stroke::Line(cx - 4.5, cy - 3.5, cx, cy - 5.5),
        Stroke::Line(cx - 1.75, cy - 0.5, cx + 1.75, cy - 0.5),
        Stroke::Line(cx, cy - 2.25, cx, cy + 1.25),
    ];
    frame.stroke(&edges, GLYPH_STROKE, color, clip);
}
