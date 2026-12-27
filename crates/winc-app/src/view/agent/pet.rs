use std::sync::OnceLock;

use super::*;
use crate::app::agent::pet::{FRAMES_PER_POSE, POSE_COUNT, SIZE};

const FRAME: usize = 88;
const SOURCE_COLUMNS: usize = 8;
const SOURCE_FRAMES: [[usize; FRAMES_PER_POSE]; POSE_COUNT] = [
    [0, 1, 2, 3, 4, 7],
    [0, 1, 3, 6, 5, 7],
    [0, 1, 3, 4, 5, 7],
    [0, 1, 2, 3, 5, 6],
    [0, 1, 2, 3, 5, 7],
    [0, 1, 3, 4, 5, 7],
    [0, 1, 3, 5, 6, 7],
    [0, 1, 2, 3, 4, 7],
];
const ATLAS_FRAMES: usize = FRAMES_PER_POSE * POSE_COUNT;
/// 小螃蟹整体不透明度（半透明叠加，避免完全遮挡下方文字与控件）。
const PET_OPACITY: f32 = 0.55;
type PixelFrame = Vec<u8>;

fn sprites() -> Option<&'static [PixelFrame; ATLAS_FRAMES]> {
    static SPRITES: OnceLock<Option<[PixelFrame; ATLAS_FRAMES]>> = OnceLock::new();
    SPRITES
        .get_or_init(|| {
            let atlas =
                winc_preview::image::load_bytes(include_bytes!("assets/crab-cartoon.png")).ok()?;
            let winc_preview::image::Source::Raster(pixels) = atlas.source else {
                return None;
            };
            let stride = FRAME * SOURCE_COLUMNS * 4;
            if pixels.width as usize != FRAME * SOURCE_COLUMNS
                || pixels.height as usize != FRAME * POSE_COUNT
            {
                return None;
            }
            Some(std::array::from_fn(|index| {
                let pose = index / FRAMES_PER_POSE;
                let x = SOURCE_FRAMES[pose][index % FRAMES_PER_POSE] * FRAME * 4;
                let y = pose * FRAME;
                let mut sprite = Vec::with_capacity(FRAME * FRAME * 4);
                for row in y..y + FRAME {
                    let start = row * stride + x;
                    sprite.extend_from_slice(&pixels.rgba[start..start + FRAME * 4]);
                }
                let (pixels, _) = sprite.as_chunks_mut::<4>();
                for pixel in pixels {
                    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(u32::from);
                    let gray = (21 * r + 72 * g + 7 * b) / 100;
                    // Keep one fifth of the original chroma at the existing brightness.
                    for channel in &mut pixel[..3] {
                        let toned = 4 * gray + u32::from(*channel);
                        *channel = (toned * 85 / 500) as u8;
                    }
                }
                sprite
            }))
        })
        .as_ref()
}

pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>, panel: &Panel, body: Rect, send: Rect) {
    let Some(sprites) = sprites().filter(|_| body.w >= SIZE && body.h >= SIZE) else {
        app.agent_pet.hide();
        return;
    };
    let animated = app.animations_on();
    let pet = &mut app.agent_pet;
    pet.place(body, send);
    pet.update(panel.pet_activity(), std::time::Instant::now(), animated);
    frame.with_opacity(PET_OPACITY, |frame| {
        frame.pixels_scaled(
            pet.rect,
            FRAME as u32,
            FRAME as u32,
            &sprites[pet.frame],
            body,
        );
    });
}
