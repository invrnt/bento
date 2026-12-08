//! Port of `bento/adapters/media/image_formats.py`: the image formats Bento decodes (SEC-02,
//! `docs/security/android-security-review-2026-11.md`).
//!
//! Uploads come from the share sheet of any app, so their MIME type and name are attacker-chosen. Every decode goes
//! through [`identify`] / [`open_image`] with an explicit format list: the content is sniffed, and a format outside
//! the list never reaches a parser (PSD, EPS, ICNS, BMP, ICO, ...). MPO (multi-picture JPEG from phone cameras)
//! decodes as its first JPEG picture. HEIF/HEIC (and AVIF) decode through libheif behind the `heif` feature, which
//! applies the container's rotation/mirroring like `pillow-heif`; the `image` crate decodes the rest. DNG opens as
//! TIFF. [`open_formats`] drops formats whose decoder is not built in.
//!
//! Decompression bombs: like Pillow, an image above `2 * MAX_IMAGE_PIXELS` pixels is refused from its header
//! before any pixel is decoded, and the `image` crate's allocation limit (512 MiB) bounds what a decoder may
//! allocate.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use once_cell::sync::OnceCell;
use pdfium_render::prelude::Pdfium;

pub const IMAGE_FORMATS: &[&str] = &["JPEG", "MPO", "PNG", "WEBP", "GIF", "TIFF", "HEIF", "AVIF"];

/// Pillow's `Image.MAX_IMAGE_PIXELS` (`1024 * 1024 * 1024 // 4 // 3`).
pub const MAX_IMAGE_PIXELS: u64 = 1024 * 1024 * 1024 / 4 / 3;
/// Above this many pixels Pillow raises `DecompressionBombError` at open; so do we.
pub const DECOMPRESSION_BOMB_PIXELS: u64 = 2 * MAX_IMAGE_PIXELS;

/// Bytes read to identify a file (largest signature: an ISO-BMFF `ftyp` box with its compatible brands).
const SNIFF_BYTES: usize = 512;

/// Whether HEIF/HEIC decoding (libheif) is built in; Python's `register_heif` registers `pillow-heif` once.
pub fn register_heif() -> bool {
    cfg!(feature = "heif")
}

/// `IMAGE_FORMATS` whose decoder is available in this build.
pub fn open_formats() -> Vec<&'static str> {
    IMAGE_FORMATS
        .iter()
        .copied()
        .filter(|name| match *name {
            "HEIF" => register_heif(),
            "AVIF" => avif_supported(),
            _ => true,
        })
        .collect()
}

#[cfg(feature = "heif")]
fn avif_supported() -> bool {
    static AVIF: OnceCell<bool> = OnceCell::new();
    *AVIF.get_or_init(|| {
        let lib = libheif_rs::LibHeif::new();
        !lib.decoder_descriptors(1, Some(libheif_rs::CompressionFormat::Av1))
            .is_empty()
    })
}

#[cfg(not(feature = "heif"))]
fn avif_supported() -> bool {
    false
}

/// A container format Bento may decode, as Pillow names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceFormat {
    Jpeg,
    Png,
    Webp,
    Gif,
    Tiff,
    Heif,
    Avif,
}

impl SourceFormat {
    /// The Pillow format name (`Image.format`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Webp => "WEBP",
            Self::Gif => "GIF",
            Self::Tiff => "TIFF",
            Self::Heif => "HEIF",
            Self::Avif => "AVIF",
        }
    }

    fn allowed_by(&self, formats: &[&str]) -> bool {
        let name = self.as_str();
        formats
            .iter()
            .any(|allowed| *allowed == name || (*self == Self::Jpeg && *allowed == "MPO"))
    }

    fn image_format(&self) -> Option<ImageFormat> {
        match self {
            Self::Jpeg => Some(ImageFormat::Jpeg),
            Self::Png => Some(ImageFormat::Png),
            Self::Webp => Some(ImageFormat::WebP),
            Self::Gif => Some(ImageFormat::Gif),
            Self::Tiff => Some(ImageFormat::Tiff),
            Self::Heif | Self::Avif => None,
        }
    }
}

/// Why an image could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum ImageOpenError {
    /// No allowlisted decoder recognises the content (Pillow's `UnidentifiedImageError`).
    #[error("cannot identify image file")]
    Unidentified,
    #[error("Image size ({pixels} pixels) exceeds limit of {limit} pixels, could be decompression bomb DOS attack.")]
    DecompressionBomb { pixels: u64, limit: u64 },
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("cannot decode image: {0}")]
    Decode(String),
}

/// An opened image: decoded pixels plus the container format.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub image: DynamicImage,
    pub format: SourceFormat,
}

/// The container format of `header` (the first bytes of a file), if it is one Bento may decode.
pub fn identify_format(header: &[u8]) -> Option<SourceFormat> {
    if header.starts_with(b"\xff\xd8\xff") {
        return Some(SourceFormat::Jpeg);
    }
    if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(SourceFormat::Png);
    }
    if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        return Some(SourceFormat::Gif);
    }
    if header.len() >= 12 && &header[0..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        return Some(SourceFormat::Webp);
    }
    if header.starts_with(b"II*\x00") || header.starts_with(b"MM\x00*") || header.starts_with(b"II+\x00") {
        return Some(SourceFormat::Tiff);
    }
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        return heif_family(header);
    }
    None
}

fn heif_family(header: &[u8]) -> Option<SourceFormat> {
    const HEIC: [&[u8; 4]; 6] = [b"heic", b"heix", b"hevc", b"heim", b"heis", b"hevx"];
    const HEIF: [&[u8; 4]; 2] = [b"mif1", b"msf1"];
    const AVIF: [&[u8; 4]; 2] = [b"avif", b"avis"];
    let major = &header[8..12];
    let box_size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let end = if box_size >= 16 { header.len().min(box_size) } else { 16 };
    let mut compatible: Vec<&[u8]> = Vec::new();
    let mut index = 16;
    while index + 4 <= end {
        compatible.push(&header[index..index + 4]);
        index += 4;
    }
    let is = |brand: &[u8], set: &[&[u8; 4]]| set.iter().any(|candidate| &candidate[..] == brand);
    if is(major, &HEIC) || (is(major, &HEIF) && !compatible.iter().any(|brand| is(brand, &AVIF))) {
        return Some(SourceFormat::Heif);
    }
    if is(major, &AVIF) || (is(major, &HEIF) && compatible.iter().any(|brand| is(brand, &AVIF))) {
        return Some(SourceFormat::Avif);
    }
    None
}

fn sniff(path: &Path, formats: &[&str]) -> Result<SourceFormat, ImageOpenError> {
    let mut file = File::open(path)?;
    let header = super::read_up_to(&mut file, SNIFF_BYTES)?;
    let format = identify_format(&header).ok_or(ImageOpenError::Unidentified)?;
    if !format.allowed_by(formats) {
        return Err(ImageOpenError::Unidentified);
    }
    if matches!(format, SourceFormat::Heif) && !register_heif() {
        return Err(ImageOpenError::Unidentified);
    }
    if matches!(format, SourceFormat::Avif) && !avif_supported() {
        return Err(ImageOpenError::Unidentified);
    }
    Ok(format)
}

fn check_pixels(width: u32, height: u32) -> Result<(), ImageOpenError> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels > DECOMPRESSION_BOMB_PIXELS {
        return Err(ImageOpenError::DecompressionBomb {
            pixels,
            limit: DECOMPRESSION_BOMB_PIXELS,
        });
    }
    Ok(())
}

fn reader(path: &Path, format: ImageFormat) -> Result<ImageReader<BufReader<File>>, ImageOpenError> {
    let mut reader = ImageReader::with_format(BufReader::new(File::open(path)?), format);
    reader.limits(Limits::default());
    Ok(reader)
}

/// Header-only open (`with Image.open(path, formats=...)`): the format and the stored (unrotated) size, after the
/// allowlist and decompression-bomb checks. HEIF reports the displayed size (libheif applies its transforms).
pub fn identify(path: &Path, formats: &[&str]) -> Result<(SourceFormat, u32, u32), ImageOpenError> {
    let format = sniff(path, formats)?;
    let (width, height) = match format.image_format() {
        Some(image_format) => reader(path, image_format)?
            .into_dimensions()
            .map_err(|_| ImageOpenError::Unidentified)?,
        None => heif_dimensions(path)?,
    };
    check_pixels(width, height)?;
    Ok((format, width, height))
}

/// Full decode through the allowlist. With `exif_transpose`, the EXIF orientation is applied like
/// `ImageOps.exif_transpose` (HEIF/AVIF are already transformed by libheif, like `pillow-heif`).
pub fn open_image(path: &Path, formats: &[&str], exif_transpose: bool) -> Result<DecodedImage, ImageOpenError> {
    let format = sniff(path, formats)?;
    let image = match format.image_format() {
        Some(image_format) => {
            let mut decoder = reader(path, image_format)?
                .into_decoder()
                .map_err(|_| ImageOpenError::Unidentified)?;
            let (width, height) = decoder.dimensions();
            check_pixels(width, height)?;
            let orientation = if exif_transpose {
                decoder.orientation().ok()
            } else {
                None
            };
            let mut image =
                DynamicImage::from_decoder(decoder).map_err(|error| ImageOpenError::Decode(error.to_string()))?;
            if let Some(orientation) = orientation {
                image.apply_orientation(orientation);
            }
            image
        }
        None => decode_heif(path)?,
    };
    Ok(DecodedImage { image, format })
}

#[cfg(feature = "heif")]
fn heif_context(path: &Path) -> Result<libheif_rs::HeifContext<'static>, ImageOpenError> {
    let name = path.to_str().ok_or(ImageOpenError::Unidentified)?;
    libheif_rs::HeifContext::read_from_file(name).map_err(|_| ImageOpenError::Unidentified)
}

#[cfg(feature = "heif")]
fn heif_dimensions(path: &Path) -> Result<(u32, u32), ImageOpenError> {
    let context = heif_context(path)?;
    let handle = context
        .primary_image_handle()
        .map_err(|_| ImageOpenError::Unidentified)?;
    Ok((handle.width(), handle.height()))
}

#[cfg(feature = "heif")]
fn decode_heif(path: &Path) -> Result<DynamicImage, ImageOpenError> {
    use libheif_rs::{ColorSpace, LibHeif, RgbChroma};

    let context = heif_context(path)?;
    let handle = context
        .primary_image_handle()
        .map_err(|_| ImageOpenError::Unidentified)?;
    check_pixels(handle.width(), handle.height())?;
    let has_alpha = handle.has_alpha_channel();
    let chroma = if has_alpha { RgbChroma::Rgba } else { RgbChroma::Rgb };
    let decoded = LibHeif::new()
        .decode(&handle, ColorSpace::Rgb(chroma), None)
        .map_err(|error| ImageOpenError::Decode(error.to_string()))?;
    let planes = decoded.planes();
    let plane = planes
        .interleaved
        .ok_or_else(|| ImageOpenError::Decode("no interleaved plane".into()))?;
    let channels: usize = if has_alpha { 4 } else { 3 };
    let row_bytes = plane.width as usize * channels;
    let mut pixels = Vec::with_capacity(row_bytes * plane.height as usize);
    for row in 0..plane.height as usize {
        let start = row * plane.stride;
        let line = plane
            .data
            .get(start..start + row_bytes)
            .ok_or_else(|| ImageOpenError::Decode("truncated HEIF plane".into()))?;
        pixels.extend_from_slice(line);
    }
    let image = if has_alpha {
        image::RgbaImage::from_raw(plane.width, plane.height, pixels).map(DynamicImage::ImageRgba8)
    } else {
        image::RgbImage::from_raw(plane.width, plane.height, pixels).map(DynamicImage::ImageRgb8)
    };
    image.ok_or_else(|| ImageOpenError::Decode("bad HEIF plane size".into()))
}

#[cfg(not(feature = "heif"))]
fn heif_dimensions(_path: &Path) -> Result<(u32, u32), ImageOpenError> {
    Err(ImageOpenError::Unidentified)
}

#[cfg(not(feature = "heif"))]
fn decode_heif(_path: &Path) -> Result<DynamicImage, ImageOpenError> {
    Err(ImageOpenError::Unidentified)
}

/// The size Pillow's `Image.thumbnail((max_width, max_height))` gives: aspect kept, never enlarged, rounding to the
/// neighbour whose aspect ratio is closest (floor first on ties), at least 1 px.
pub fn thumbnail_size(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    if width == 0 || height == 0 || (max_width >= width && max_height >= height) {
        return (width, height);
    }
    let (mut x, mut y) = (max_width, max_height);
    let aspect = f64::from(width) / f64::from(height);
    if f64::from(x) / f64::from(y) >= aspect {
        let target = f64::from(y);
        x = round_aspect(target * aspect, |n| (aspect - n / target).abs());
    } else {
        let target = f64::from(x);
        y = round_aspect(target / aspect, |n| {
            if n == 0.0 { 0.0 } else { (aspect - target / n).abs() }
        });
    }
    (x, y)
}

fn round_aspect(number: f64, key: impl Fn(f64) -> f64) -> u32 {
    let floor = number.floor();
    let ceil = number.ceil();
    let chosen = if key(ceil) < key(floor) { ceil } else { floor };
    chosen.max(1.0) as u32
}

/// Pillow's `copy(); thumbnail((max_side, max_side))` (bicubic resampling).
pub fn thumbnail(image: &DynamicImage, max_side: u32) -> DynamicImage {
    let (width, height) = thumbnail_size(image.width(), image.height(), max_side, max_side);
    if (width, height) == (image.width(), image.height()) {
        return image.clone();
    }
    image.resize_exact(width, height, image::imageops::FilterType::CatmullRom)
}

/// The process-wide pdfium binding, loaded once: `libpdfium` next to the executable first, then the system
/// library. `None` when no pdfium library can be loaded (PDF thumbnails and OCR then fail like Python without
/// `pypdfium2`).
pub fn pdfium() -> Option<&'static Pdfium> {
    static PDFIUM: OnceCell<Option<Pdfium>> = OnceCell::new();
    PDFIUM
        .get_or_init(|| {
            let beside_executable = std::env::current_exe()
                .ok()
                .and_then(|exe| {
                    exe.parent()
                        .map(|dir| Pdfium::pdfium_platform_library_name_at_path(dir))
                })
                .and_then(|path| Pdfium::bind_to_library(path).ok());
            let bindings = match beside_executable {
                Some(bindings) => Some(bindings),
                None => Pdfium::bind_to_system_library().ok(),
            };
            match bindings {
                Some(bindings) => Some(Pdfium::new(bindings)),
                None => {
                    tracing::info!("pdfium library not found; PDF rendering is unavailable");
                    None
                }
            }
        })
        .as_ref()
}

/// Reads the whole file only when it is not larger than `limit` bytes.
pub(crate) fn read_bounded(path: &Path, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    let file = File::open(path)?;
    let mut buffer = Vec::new();
    file.take(limit + 1).read_to_end(&mut buffer)?;
    Ok(if buffer.len() as u64 > limit {
        None
    } else {
        Some(buffer)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn ftyp(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compatible.len();
        let mut out = (size as u32).to_be_bytes().to_vec();
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(major);
        out.extend_from_slice(&[0, 0, 0, 0]);
        for brand in compatible {
            out.extend_from_slice(*brand);
        }
        out
    }

    #[test]
    fn thumbnail_size_matches_pillow() {
        // `test_jpeg_is_draft_decoded_with_orientation_and_output_size_unchanged`: 3300x3400 after rotation.
        assert_eq!(thumbnail_size(3300, 3400, 256, 256), (248, 256));
        assert_eq!(thumbnail_size(3300, 3400, 1600, 1600), (1553, 1600));
        assert_eq!(thumbnail_size(300, 100, 256, 256), (256, 85));
        assert_eq!(thumbnail_size(100, 50, 256, 256), (100, 50));
        assert_eq!(thumbnail_size(10_000, 1, 256, 256), (256, 1));
    }

    #[test]
    fn identifies_allowlisted_containers_only() {
        assert_eq!(identify_format(b"\xff\xd8\xff\xe0"), Some(SourceFormat::Jpeg));
        assert_eq!(identify_format(b"\x89PNG\r\n\x1a\n"), Some(SourceFormat::Png));
        assert_eq!(identify_format(b"GIF89a"), Some(SourceFormat::Gif));
        assert_eq!(identify_format(b"RIFF\0\0\0\0WEBPVP8 "), Some(SourceFormat::Webp));
        assert_eq!(identify_format(b"II*\0"), Some(SourceFormat::Tiff));
        assert_eq!(identify_format(&ftyp(b"heic", &[b"mif1"])), Some(SourceFormat::Heif));
        assert_eq!(identify_format(&ftyp(b"mif1", &[b"avif"])), Some(SourceFormat::Avif));
        assert_eq!(identify_format(&ftyp(b"isom", &[b"mp41"])), None);
        assert_eq!(identify_format(b"8BPS\0\x01"), None); // PSD never reaches a parser
        assert_eq!(identify_format(b"BM"), None); // nor BMP
    }

    #[test]
    fn disallowed_format_is_unidentified() {
        let dir = std::env::temp_dir().join(format!("bento-fmt-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        image::RgbImage::new(4, 3)
            .save_with_format(&path, ImageFormat::Png)
            .unwrap();
        assert!(matches!(identify(&path, &["JPEG"]), Err(ImageOpenError::Unidentified)));
        let (format, width, height) = identify(&path, &open_formats()).unwrap();
        assert_eq!((format, width, height), (SourceFormat::Png, 4, 3));
        let psd = dir.join("b.psd");
        std::fs::write(&psd, b"8BPS\0\x01\0\0\0\0\0\0").unwrap();
        assert!(matches!(
            open_image(&psd, &open_formats(), true),
            Err(ImageOpenError::Unidentified)
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exif_orientation_is_applied_on_open() {
        let dir = std::env::temp_dir().join(format!("bento-orient-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rot.jpg");
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode_image(&image::RgbImage::new(40, 20))
            .unwrap();
        std::fs::write(&path, insert_orientation_app1(&jpeg, 6)).unwrap();
        let opened = open_image(&path, &open_formats(), true).unwrap();
        assert_eq!((opened.image.width(), opened.image.height()), (20, 40));
        let (_, width, height) = identify(&path, &open_formats()).unwrap();
        assert_eq!((width, height), (40, 20)); // header size stays unrotated, like Pillow's `size`
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A JPEG with an APP1 Exif segment holding only `Orientation`.
    pub(crate) fn insert_orientation_app1(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut tiff = b"MM\0*\0\0\0\x08".to_vec();
        tiff.extend_from_slice(&1u16.to_be_bytes());
        tiff.extend_from_slice(&0x0112u16.to_be_bytes());
        tiff.extend_from_slice(&3u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&0u32.to_be_bytes());
        let mut segment = b"Exif\0\0".to_vec();
        segment.extend_from_slice(&tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((segment.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&segment);
        out.extend_from_slice(&jpeg[2..]);
        out
    }
}
