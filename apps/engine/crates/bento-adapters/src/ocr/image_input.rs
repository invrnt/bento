//! Port of `bento/adapters/ocr/image_input.py`: OCR input decoding through the image allowlist (SEC-02,
//! `crate::media::image_formats`).
//!
//! The OCR engine must never open the path with every decoder enabled, so a PSD, EPS, ICNS or FLI file labelled as
//! an image would reach parsers Bento deliberately excludes. Input is identified (and decoded) here instead: full
//! resolution (OCR quality is unchanged), EXIF orientation applied, and a pixel mode the engine handles.

use std::path::Path;

use bento_domain::errors::DomainError;
use image::DynamicImage;

use crate::media::image_formats::{ImageOpenError, identify, open_formats, open_image};
use crate::media::runtime_error;

pub const UNIDENTIFIED_MEDIA_TYPE: &str = "application/octet-stream";
/// `bento-ocr` exit code (and `{"error": "unsupported_image"}`) for a file no allowlisted decoder identifies.
pub const HELPER_UNSUPPORTED_EXIT_CODE: i32 = 3;

fn open_error(error: ImageOpenError) -> DomainError {
    match error {
        ImageOpenError::Unidentified => DomainError::unsupported_media_type(UNIDENTIFIED_MEDIA_TYPE),
        other => runtime_error(other.to_string()),
    }
}

/// `UnsupportedMediaTypeError` unless an allowlisted decoder identifies `path` (header only).
pub fn ensure_ocr_image_format(path: &Path) -> Result<(), DomainError> {
    identify(path, &open_formats()).map(|_| ()).map_err(open_error)
}

/// The full-resolution, EXIF-oriented image of `path`, decoded only by an allowlisted decoder, in a mode the OCR
/// engine understands (RGB, RGBA, L, LA; anything else becomes RGBA when it has alpha, else RGB).
pub fn load_ocr_image(path: &Path) -> Result<DynamicImage, DomainError> {
    let image = open_image(path, &open_formats(), true).map_err(open_error)?.image;
    Ok(match image {
        DynamicImage::ImageRgb8(_)
        | DynamicImage::ImageRgba8(_)
        | DynamicImage::ImageLuma8(_)
        | DynamicImage::ImageLumaA8(_) => image,
        other if other.color().has_alpha() => DynamicImage::ImageRgba8(other.to_rgba8()),
        other => DynamicImage::ImageRgb8(other.to_rgb8()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bento-ocrin-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_ocr_image_keeps_full_resolution() {
        let dir = temp_dir();
        let path = dir.join("big.png");
        image::RgbImage::new(3000, 20).save(&path).unwrap();
        let image = load_ocr_image(&path).unwrap();
        assert_eq!((image.width(), image.height()), (3000, 20));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn sixteen_bit_images_become_a_mode_the_engine_understands() {
        let dir = temp_dir();
        let path = dir.join("deep.png");
        image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(4, 4)
            .save(&path)
            .unwrap();
        assert!(matches!(load_ocr_image(&path).unwrap(), DynamicImage::ImageRgba8(_)));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn disallowed_formats_never_reach_their_parser() {
        let dir = temp_dir();
        let path = dir.join("layers.png"); // a PSD labelled as an image
        std::fs::write(&path, b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03").unwrap();
        let error = ensure_ocr_image_format(&path).unwrap_err();
        assert_eq!(error.code, "unsupported_media_type");
        assert_eq!(load_ocr_image(&path).unwrap_err().code, "unsupported_media_type");
        std::fs::remove_dir_all(dir).ok();
    }
}
