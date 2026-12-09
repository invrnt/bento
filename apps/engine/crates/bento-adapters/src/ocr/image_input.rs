//! OCR input decoding through the image allowlist (SEC-02,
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
    use std::path::PathBuf;

    /// A little-endian TIFF/EXIF block whose only IFD0 entry is the orientation tag (0x0112, SHORT).
    fn exif_orientation(orientation: u16) -> Vec<u8> {
        let mut exif = b"II*\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00".to_vec();
        exif.extend_from_slice(&orientation.to_le_bytes());
        exif.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        exif
    }

    fn jpeg_with_orientation(path: &Path, width: u32, height: u32, orientation: u16) -> PathBuf {
        use image::ImageEncoder;
        let pixels = image::RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]));
        let mut data = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut data);
        encoder.set_exif_metadata(exif_orientation(orientation)).unwrap();
        encoder
            .write_image(pixels.as_raw(), width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(path, data).unwrap();
        path.to_path_buf()
    }

    /// An 8-bit palette PNG (colour type 3) where every pixel is palette index 3.
    fn palette_png(path: &Path, width: u32, height: u32) {
        use std::io::Write;
        fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut crc = flate2::Crc::new();
            crc.update(kind);
            crc.update(data);
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&crc.sum().to_be_bytes());
        }
        let mut header = Vec::new();
        header.extend_from_slice(&width.to_be_bytes());
        header.extend_from_slice(&height.to_be_bytes());
        header.extend_from_slice(&[8, 3, 0, 0, 0]);
        let palette: Vec<u8> = (0..4u8).flat_map(|index| [index * 60, 100, 200 - index * 40]).collect();
        let mut raw = Vec::new();
        for _ in 0..height {
            raw.push(0); // filter: none
            raw.resize(raw.len() + width as usize, 3);
        }
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        zlib.write_all(&raw).unwrap();
        let compressed = zlib.finish().unwrap();

        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(&mut out, b"IHDR", &header);
        chunk(&mut out, b"PLTE", &palette);
        chunk(&mut out, b"IDAT", &compressed);
        chunk(&mut out, b"IEND", &[]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn load_ocr_image_keeps_full_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        image::RgbImage::new(3000, 20).save(&path).unwrap();
        let image = load_ocr_image(&path).unwrap();
        assert_eq!((image.width(), image.height()), (3000, 20));
    }

    #[test]
    fn load_ocr_image_keeps_full_resolution_and_applies_exif_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let path = jpeg_with_orientation(&dir.path().join("scan.jpg"), 900, 300, 6);

        let image = load_ocr_image(&path).unwrap();

        assert_eq!((image.width(), image.height()), (300, 900)); // rotated, never downscaled
        assert!(matches!(image, DynamicImage::ImageRgb8(_)));
    }

    #[test]
    fn load_ocr_image_hands_the_engine_a_mode_it_understands() {
        let dir = tempfile::tempdir().unwrap();
        let palette = dir.path().join("palette.png");
        palette_png(&palette, 6, 4);
        let transparent = dir.path().join("transparent.png");
        image::RgbaImage::new(6, 4).save(&transparent).unwrap();
        let gray = dir.path().join("gray.png");
        image::GrayImage::from_pixel(6, 4, image::Luma([128]))
            .save(&gray)
            .unwrap();

        let decoded = load_ocr_image(&palette).unwrap();
        assert!(matches!(decoded, DynamicImage::ImageRgb8(_)));
        assert_eq!((decoded.width(), decoded.height()), (6, 4));
        // The engine blends alpha onto a contrasting background itself.
        assert!(matches!(
            load_ocr_image(&transparent).unwrap(),
            DynamicImage::ImageRgba8(_)
        ));
        assert!(matches!(load_ocr_image(&gray).unwrap(), DynamicImage::ImageLuma8(_)));
    }

    #[test]
    fn sixteen_bit_images_become_a_mode_the_engine_understands() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep.png");
        image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(4, 4)
            .save(&path)
            .unwrap();
        assert!(matches!(load_ocr_image(&path).unwrap(), DynamicImage::ImageRgba8(_)));
    }

    #[test]
    fn disallowed_formats_never_reach_their_parser() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layers.png"); // a PSD labelled as an image
        std::fs::write(&path, b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03").unwrap();
        let error = ensure_ocr_image_format(&path).unwrap_err();
        assert_eq!(error.code, "unsupported_media_type");
        assert_eq!(load_ocr_image(&path).unwrap_err().code, "unsupported_media_type");
    }
}
