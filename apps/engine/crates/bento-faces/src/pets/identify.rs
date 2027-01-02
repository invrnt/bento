//! The identifier's input (DINOv2's usual one): the animal's box with a little margin, its shorter side resized to 256
//! (bicubic), and the 224×224 center.

use image::RgbImage;
use image::imageops::{FilterType, crop_imm, resize};

/// Side of the square identifier input.
pub const INPUT_SIDE: u32 = 224;
/// The shorter side before the center is cropped.
const RESIZED_SIDE: u32 = 256;
/// Margin around the box, as a fraction of its longer side.
const MARGIN: f64 = 0.05;

/// The `[1, 3, 224, 224]` tensor of the animal at `corners` (fractions of `image`).
pub fn input_tensor(image: &RgbImage, corners: &[f64; 4]) -> Vec<f32> {
    let [x, y, width, height] = crop_rect(corners, image.width(), image.height());
    let crop = crop_imm(image, x, y, width, height).to_image();
    let (width, height) = resized_size(width, height);
    let resized = resize(&crop, width, height, FilterType::CatmullRom);
    let (left, top) = ((width - INPUT_SIDE) / 2, (height - INPUT_SIDE) / 2);
    super::normalized_chw(&crop_imm(&resized, left, top, INPUT_SIDE, INPUT_SIDE).to_image())
}

/// `[x, y, width, height]` in pixels of the box at `corners` (fractions of a `width × height` image) with the margin on
/// every side, clamped to the image.
fn crop_rect(corners: &[f64; 4], width: u32, height: u32) -> [u32; 4] {
    let (w, h) = (f64::from(width), f64::from(height));
    let [x0, y0, x1, y1] = [corners[0] * w, corners[1] * h, corners[2] * w, corners[3] * h];
    let margin = MARGIN * (x1 - x0).max(y1 - y0);
    let (left, top) = ((x0 - margin).max(0.0) as u32, (y0 - margin).max(0.0) as u32);
    let (right, bottom) = ((x1 + margin).min(w) as u32, (y1 + margin).min(h) as u32);
    [
        left,
        top,
        right.saturating_sub(left).max(1),
        bottom.saturating_sub(top).max(1),
    ]
}

/// The size with the shorter side at 256, the longer one in proportion (truncated).
fn resized_size(width: u32, height: u32) -> (u32, u32) {
    let long = |long: u32, short: u32| (u64::from(RESIZED_SIDE) * u64::from(long) / u64::from(short)) as u32;
    if width <= height {
        (RESIZED_SIDE, long(height, width))
    } else {
        (long(width, height), RESIZED_SIDE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_with_a_margin_of_the_longer_side_inside_the_image() {
        // 200×100 px at (100, 100): a margin of 10 px on every side.
        assert_eq!(crop_rect(&[0.1, 0.2, 0.3, 0.4], 1000, 500), [90, 90, 220, 120]);
        assert_eq!(crop_rect(&[0.0, 0.0, 1.0, 1.0], 1000, 500), [0, 0, 1000, 500]);
        assert_eq!(crop_rect(&[0.5, 0.5, 1.0, 1.0], 101, 101), [47, 47, 54, 54]);
    }

    #[test]
    fn the_shorter_side_becomes_256() {
        assert_eq!(resized_size(400, 200), (512, 256));
        assert_eq!(resized_size(333, 500), (256, 384));
        assert_eq!(resized_size(64, 64), (256, 256));
    }

    #[test]
    fn takes_the_center_of_the_animal() {
        // Black outside the box (and its margin), white inside.
        let image = RgbImage::from_fn(600, 400, |x, y| {
            let inside = (190..410).contains(&x) && (90..310).contains(&y);
            image::Rgb([if inside { 255 } else { 0 }; 3])
        });
        let tensor = input_tensor(&image, &[200.0 / 600.0, 0.25, 400.0 / 600.0, 0.75]);
        let plane = (INPUT_SIDE * INPUT_SIDE) as usize;
        assert_eq!(tensor.len(), 3 * plane);
        let white: f32 = (1.0 - 0.485) / 0.229;
        assert!(tensor[..plane].iter().all(|v| (v - white).abs() < 1e-3));
    }
}
