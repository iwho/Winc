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
const PET_OPACITY: f32 = 0.7;
/// 与预览 `filter: saturate(.85)` 对齐，保持原亮度，仅降低饱和度至 85%。
const PET_SATURATION: f32 = 0.85;
/// 新版 88×88 图集底部有 12–18px 透明留白（56px 下约 7.6–11.5px），绘制时下移 6px 让螃蟹贴近发送按钮且不遮挡。
const PET_DRAW_OFFSET_Y: f32 = 6.0;
type PixelFrame = Vec<u8>;

fn tone_pixel(pixel: &mut [u8; 4]) {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(f32::from);
    let gray = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    for channel in &mut pixel[..3] {
        *channel = (gray + PET_SATURATION * (f32::from(*channel) - gray))
            .round()
            .clamp(0.0, 255.0) as u8;
    }
}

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
                    tone_pixel(pixel);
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
    let draw_rect = Rect::new(
        pet.rect.x,
        pet.rect.y + PET_DRAW_OFFSET_Y,
        pet.rect.w,
        pet.rect.h,
    );
    frame.with_opacity(PET_OPACITY, |frame| {
        frame.pixels_scaled(
            draw_rect,
            FRAME as u32,
            FRAME as u32,
            &sprites[pet.frame],
            body,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pet_tone_matches_85_percent_saturation_at_original_brightness() {
        assert!((PET_OPACITY - 0.7).abs() < f32::EPSILON);
        let cases = [
            ([0xff, 0x57, 0x42, 0xff], [235, 92, 74, 0xff]),
            ([0xed, 0x48, 0x39, 0xff], [217, 77, 64, 0xff]),
            ([0xcb, 0x35, 0x2c, 0xff], [185, 58, 50, 0xff]),
            ([0x08, 0x14, 0x31, 0xff], [10, 20, 45, 0xff]),
            ([0xff, 0xae, 0x22, 0xff], [244, 175, 56, 0xff]),
            ([0x44, 0xbd, 0xe8, 0xff], [83, 186, 222, 0xff]),
            ([0x47, 0x55, 0x76, 0xff], [73, 85, 113, 0xff]),
            ([0xff, 0xff, 0xff, 0x80], [255, 255, 255, 0x80]),
            ([0x00, 0x00, 0x00, 0x00], [0, 0, 0, 0x00]),
        ];
        for (input, expected) in cases {
            let mut pixel = input;
            tone_pixel(&mut pixel);
            assert_eq!(pixel, expected, "input {input:?}");
        }
    }

    #[test]
    fn pet_atlas_is_transparent_full_color_and_covers_all_source_frames() {
        let atlas =
            winc_preview::image::load_bytes(include_bytes!("assets/crab-cartoon.png")).unwrap();
        let winc_preview::image::Source::Raster(pixels) = atlas.source else {
            panic!("pet atlas must decode to raster pixels");
        };
        assert_eq!(pixels.width as usize, FRAME * SOURCE_COLUMNS);
        assert_eq!(pixels.height as usize, FRAME * POSE_COUNT);

        // Verify the embedded PNG itself keeps full source color (#ff5742) without pre-desaturation.
        assert!(
            pixels
                .rgba
                .as_chunks::<4>()
                .0
                .contains(&[0xff, 0x57, 0x42, 0xff]),
            "atlas must store full-color #ff5742 pixels to avoid double desaturation"
        );

        let sprites = sprites().expect("pet sprites must load");
        assert_eq!(sprites.len(), ATLAS_FRAMES);
        for (index, sprite) in sprites.iter().enumerate() {
            assert_eq!(sprite.len(), FRAME * FRAME * 4);
            let (px, _) = sprite.as_chunks::<4>();
            assert!(
                px.iter().any(|p| p[3] == 0),
                "sprite {index} must have transparent background pixels"
            );
            assert!(
                px.iter().any(|p| p[3] == 255),
                "sprite {index} must contain opaque artwork pixels"
            );
            // Pose 3 (Waiting) frames 0/1/3/4 touch the x=0/x=87 boundary in the source viewBox.
            let pose = index / FRAMES_PER_POSE;
            if pose != 3 {
                let border_alpha = (0..FRAME)
                    .flat_map(|k| [(k, 0), (k, FRAME - 1), (0, k), (FRAME - 1, k)])
                    .map(|(x, y)| px[y * FRAME + x][3])
                    .max()
                    .unwrap();
                assert_eq!(
                    border_alpha, 0,
                    "pose {pose} frame {} should keep transparent 1px border",
                    index % FRAMES_PER_POSE
                );
            }
        }
    }
}
