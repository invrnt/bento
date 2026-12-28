//! The 64-bit difference hash (dHash) of a thumbnail, for the similar-photos cleanup (`bento_domain::cleanup`).
//!
//! The thumbnail is decoded (JPEG, PNG or WebP only: the formats Bento writes thumbnails in), turned grey and
//! area-averaged down to 9×8; the domain turns that grid into bits.

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};

use bento_domain::cleanup::{DHASH_HEIGHT, DHASH_WIDTH, dhash_from_luma};

const THUMBNAIL_FORMATS: &[ImageFormat] = &[ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP];

/// Thumbnails are small: anything bigger than this is not one.
const MAX_THUMBNAIL_BYTES: usize = 8 * 1024 * 1024;

pub fn dhash_of_image(image: &DynamicImage) -> Option<u64> {
    let grid = image
        .grayscale()
        .resize_exact(DHASH_WIDTH as u32, DHASH_HEIGHT as u32, FilterType::Triangle)
        .to_luma8();
    dhash_from_luma(grid.as_raw()).ok()
}

/// The hash of encoded thumbnail bytes; `None` when they are not a JPEG, PNG or WebP image that decodes.
pub fn dhash_of_bytes(bytes: &[u8]) -> Option<u64> {
    if bytes.len() > MAX_THUMBNAIL_BYTES {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    if !THUMBNAIL_FORMATS.contains(&format) {
        return None;
    }
    let image = image::load_from_memory_with_format(bytes, format).ok()?;
    dhash_of_image(&image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::cleanup::{SIMILAR_MAX_DISTANCE, hamming_distance};
    use image::{Rgb, RgbImage};

    /// A photo-like scene: a sky gradient, a sun, hills and some texture, from a seed.
    fn scene(seed: u32, width: u32, height: u32) -> RgbImage {
        let s = seed as f32;
        RgbImage::from_fn(width, height, |x, y| {
            let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
            let hill = 0.6 + 0.12 * ((u * (3.0 + s) + s).sin()) + 0.05 * ((u * 11.0 + s * 2.0).cos());
            let sun = ((u - 0.2 - 0.07 * s).powi(2) + (v - 0.25).powi(2)).sqrt() < 0.09;
            let texture = (((x * (7 + seed)) ^ (y * 13)) % 17) as f32;
            if sun {
                Rgb([250, 220, 120])
            } else if v > hill {
                Rgb([
                    (40.0 + texture * 2.0) as u8,
                    (110.0 + 60.0 * u) as u8,
                    (40.0 + 20.0 * s) as u8,
                ])
            } else {
                Rgb([
                    (90.0 + 80.0 * v) as u8,
                    (140.0 + 60.0 * v) as u8,
                    (230.0 - 20.0 * u) as u8,
                ])
            }
        })
    }

    fn jpeg(image: &RgbImage, quality: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
            .encode_image(image)
            .unwrap();
        bytes
    }

    fn hash(image: &RgbImage, quality: u8) -> u64 {
        dhash_of_bytes(&jpeg(image, quality)).unwrap()
    }

    #[test]
    fn copies_and_light_edits_stay_within_the_threshold() {
        let original = scene(1, 256, 192);
        let base = hash(&original, 90);
        let brighter = RgbImage::from_fn(256, 192, |x, y| {
            let Rgb([r, g, b]) = *original.get_pixel(x, y);
            Rgb([r.saturating_add(25), g.saturating_add(25), b.saturating_add(25)])
        });
        let cropped = image::imageops::crop_imm(&original, 3, 2, 250, 188).to_image();
        let smaller = image::imageops::resize(&original, 160, 120, FilterType::Triangle);
        let mut png = Vec::new();
        DynamicImage::ImageRgb8(original.clone())
            .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let variants = [
            ("recompressed", hash(&original, 35)),
            ("brighter", hash(&brighter, 90)),
            ("cropped", hash(&cropped, 90)),
            ("resized", hash(&smaller, 90)),
            ("png", dhash_of_bytes(&png).unwrap()),
        ];
        for (name, variant) in variants {
            let distance = hamming_distance(base, variant);
            assert!(distance <= SIMILAR_MAX_DISTANCE, "{name}: {distance}");
        }
    }

    #[test]
    fn different_scenes_are_far_apart() {
        let hashes: Vec<u64> = (1..6).map(|seed| hash(&scene(seed, 256, 192), 90)).collect();
        for a in 0..hashes.len() {
            for b in a + 1..hashes.len() {
                let distance = hamming_distance(hashes[a], hashes[b]);
                assert!(distance > SIMILAR_MAX_DISTANCE, "{a} vs {b}: {distance}");
            }
        }
    }

    #[test]
    fn only_thumbnail_formats_decode() {
        assert_eq!(dhash_of_bytes(b"not an image"), None);
        let mut gif = Vec::new();
        DynamicImage::ImageRgb8(scene(1, 16, 16))
            .write_to(&mut std::io::Cursor::new(&mut gif), ImageFormat::Gif)
            .unwrap();
        assert_eq!(dhash_of_bytes(&gif), None);
        let mut truncated = jpeg(&scene(1, 64, 64), 90);
        truncated.truncate(40);
        assert_eq!(dhash_of_bytes(&truncated), None);
    }
}
