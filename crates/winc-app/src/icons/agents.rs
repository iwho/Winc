//! 终端标签的编程助手图标。以中心点定位，外沿与同一列的终端图标相齐。

use super::*;
use cpui_render::{ColorStop, FillRule, GradientShape, Path};

/// Claude Code 的放射纹，短长交错，保留小尺寸下的间隙。
pub(crate) fn claude(frame: &mut Frame<'_>, (x, y): (f32, f32), dark: bool, clip: Rect) {
    let rays = [
        (6.3, -1.2),
        (5.1, 1.6),
        (4.1, 5.0),
        (0.4, 5.5),
        (-2.8, 6.0),
        (-4.0, 3.3),
        (-6.3, 1.4),
        (-5.6, -1.8),
        (-3.9, -4.9),
        (-0.8, -5.4),
        (2.6, -6.1),
        (4.5, -3.2),
    ];
    let lines = rays.map(|(dx, dy)| Stroke::Line(x, y, x + dx, y + dy));
    let ink = Color::hex(if dark { 0xf69c73 } else { 0xd46440 });
    frame.stroke(&lines, MARK_STROKE, ink, clip);
}

/// Codex 的云形轮廓和命令提示符。
pub(crate) fn codex(frame: &mut Frame<'_>, (x, y): (f32, f32), dark: bool, clip: Rect) {
    let fill = Color::hex(if dark { 0x72b2ff } else { 0x226cdb });
    let ink = Color::hex(if dark { 0x122445 } else { 0xffffff });
    for (dx, dy) in [
        (3.4, 0.9),
        (0.9, 3.4),
        (-2.5, 2.5),
        (-3.4, -0.9),
        (-0.9, -3.4),
        (2.5, -2.5),
    ] {
        let lobe = Rect::new(x + dx - 3.6, y + dy - 3.6, 7.2, 7.2);
        frame.rect_clipped(lobe, 3.6, fill, clip);
    }
    frame.stroke(
        &[
            Stroke::Line(x - 3.2, y - 2.0, x - 1.1, y),
            Stroke::Line(x - 1.1, y, x - 3.2, y + 2.0),
            Stroke::Line(x + 0.5, y + 2.0, x + 3.3, y + 2.0),
        ],
        GLYPH_STROKE,
        ink,
        clip,
    );
}

/// Gemini CLI 的四色星芒。
pub(crate) fn gemini(frame: &mut Frame<'_>, (x, y): (f32, f32), dark: bool, clip: Rect) {
    let mut path = Path::new();
    path.move_to(x, y - 7.5)
        .quad_to(x + 1.3, y - 1.3, x + 7.5, y)
        .quad_to(x + 1.3, y + 1.3, x, y + 7.5)
        .quad_to(x - 1.3, y + 1.3, x - 7.5, y)
        .quad_to(x - 1.3, y - 1.3, x, y - 7.5)
        .close();
    let colors = if dark {
        [0x58d5ee, 0x729aff, 0xbc87ff, 0xff91af]
    } else {
        [0x159fdb, 0x3469f5, 0x924fea, 0xe85b8a]
    };
    let stops = [
        ColorStop::new(Color::hex(colors[0]), 0.20),
        ColorStop::new(Color::hex(colors[1]), 0.40),
        ColorStop::new(Color::hex(colors[2]), 0.56),
        ColorStop::new(Color::hex(colors[3]), 0.77),
    ];
    frame.fill_path_gradient(
        &path,
        FillRule::NonZero,
        GradientShape::Linear(45.0),
        &stops,
        Rect::new(x - 7.5, y - 7.5, 15.0, 15.0),
        clip,
    );
}
