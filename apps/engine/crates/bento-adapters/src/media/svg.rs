//! SVG rasterization (resvg) for thumbnails, previews and OCR.
//!
//! `image/svg+xml` files are images, so they reach the thumbnail and OCR jobs, but the raster decoders of
//! [`super::image_formats`] cannot read vector graphics. They are drawn here instead, on a white background (SVG
//! art is often black on transparent, which would turn black in a JPEG), with their longest side scaled to the
//! requested size.
//!
//! Safety: the file is size-capped before parsing, `<image>` elements may only embed `data:` URLs (never a path on
//! disk: an SVG must not read other local files into its preview), and usvg bounds the element nesting depth.

use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use image::{DynamicImage, RgbaImage};
use resvg::tiny_skia::{Color, Pixmap, Transform};
use resvg::usvg::{self, FontdbResolver, ImageHrefResolver, Options, Resolvers, Tree};

use super::image_formats::{ImageOpenError, read_bounded};

/// Largest SVG (or SVGZ) file rasterized.
pub const MAX_SVG_BYTES: u64 = 32 * 1024 * 1024;
/// Bytes read to recognise an SVG document (XML declaration, comments and a DOCTYPE may come before `<svg`).
const SNIFF_BYTES: usize = 4096;

/// System fonts, loaded once and only when an SVG first draws text.
static FONTS: LazyLock<FontdbResolver> = LazyLock::new(FontdbResolver::system);

/// Whether `path` holds an SVG document (plain or gzip-compressed), judged from its content, not its name.
pub fn is_svg(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(header) = super::read_up_to(&mut file, SNIFF_BYTES) else {
        return false;
    };
    if header.starts_with(&[0x1f, 0x8b]) {
        let Ok(mut rest) = std::fs::File::open(path) else {
            return false;
        };
        let mut inflated = Vec::with_capacity(SNIFF_BYTES);
        let mut decoder = flate2::read::GzDecoder::new(&mut rest).take(SNIFF_BYTES as u64);
        // A truncated read still yields the bytes inflated so far.
        let _ = decoder.read_to_end(&mut inflated);
        return looks_like_svg(&inflated);
    }
    looks_like_svg(&header)
}

fn looks_like_svg(header: &[u8]) -> bool {
    let header = header.strip_prefix(b"\xef\xbb\xbf").unwrap_or(header);
    let start = header
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(header.len());
    let header = &header[start..];
    if !header.starts_with(b"<") {
        return false;
    }
    header.windows(4).any(|window| window.eq_ignore_ascii_case(b"<svg"))
}

/// The SVG at `path` drawn on white, its longest side `max_side` pixels (small icons are scaled up: they are
/// vectors).
pub fn render_svg(path: &Path, max_side: u32) -> Result<DynamicImage, ImageOpenError> {
    let data = read_bounded(path, MAX_SVG_BYTES)?
        .ok_or_else(|| ImageOpenError::Decode(format!("SVG larger than {MAX_SVG_BYTES} bytes")))?;
    let tree = parse(&data)?;
    let size = tree.size();
    let longest = size.width().max(size.height());
    if !longest.is_finite() || longest <= 0.0 {
        return Err(ImageOpenError::Decode("SVG has no size".into()));
    }
    let scale = max_side.max(1) as f32 / longest;
    let width = ((size.width() * scale).round() as u32).clamp(1, max_side.max(1));
    let height = ((size.height() * scale).round() as u32).clamp(1, max_side.max(1));
    let mut pixmap =
        Pixmap::new(width, height).ok_or_else(|| ImageOpenError::Decode("SVG canvas could not be allocated".into()))?;
    pixmap.fill(Color::WHITE);
    let transform = Transform::from_scale(width as f32 / size.width(), height as f32 / size.height());
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    // Opaque everywhere (white background), so the premultiplied pixels are plain RGBA.
    let rgba = RgbaImage::from_raw(width, height, pixmap.take())
        .ok_or_else(|| ImageOpenError::Decode("SVG canvas has the wrong size".into()))?;
    Ok(DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(rgba).to_rgb8()))
}

fn parse(data: &[u8]) -> Result<Tree, ImageOpenError> {
    let resolvers = Resolvers {
        image_href: ImageHrefResolver {
            resolve_data: ImageHrefResolver::default_data_resolver(),
            // Never follow an href to a file: only embedded (`data:`) images are drawn.
            resolve_string: Box::new(|_, _, _| None),
        },
        font: &*FONTS,
    };
    Tree::from_data(data, &Options::default(), &resolvers).map_err(|error| match error {
        usvg::Error::NotAnUtf8Str | usvg::Error::MalformedGZip | usvg::Error::ParsingFailed(_) => {
            ImageOpenError::Unidentified
        }
        other => ImageOpenError::Decode(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, data: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    const SQUARE: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<!-- exported -->
<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20" viewBox="0 0 40 20">
  <rect x="0" y="0" width="20" height="20" fill="#ff0000"/>
</svg>"##;

    #[test]
    fn recognises_svg_by_content() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_svg(&write(dir.path(), "a.bin", SQUARE.as_bytes())));
        assert!(is_svg(&write(
            dir.path(),
            "bom",
            "\u{feff}  <SVG xmlns='http://www.w3.org/2000/svg'/>".as_bytes()
        )));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, SQUARE.as_bytes()).unwrap();
        assert!(is_svg(&write(dir.path(), "a.svgz", &gz.finish().unwrap())));

        assert!(!is_svg(&write(dir.path(), "note.svg", b"just text mentioning <svg")));
        assert!(!is_svg(&write(dir.path(), "page.html", b"<html><body></body></html>")));
        assert!(!is_svg(&write(dir.path(), "x.png", b"\x89PNG\r\n\x1a\n")));
        assert!(!is_svg(&dir.path().join("missing.svg")));
    }

    #[test]
    fn renders_on_white_scaled_to_the_longest_side() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "square.svg", SQUARE.as_bytes());

        let image = render_svg(&path, 400).unwrap().to_rgb8();

        assert_eq!(image.dimensions(), (400, 200));
        assert_eq!(image.get_pixel(50, 100).0, [255, 0, 0]);
        // Transparent areas become white, not black.
        assert_eq!(image.get_pixel(350, 100).0, [255, 255, 255]);
    }

    #[test]
    fn local_file_references_are_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.png");
        image::RgbImage::from_pixel(10, 10, image::Rgb([0, 0, 255]))
            .save(&secret)
            .unwrap();
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">
                 <image width="10" height="10" xlink:href="{}"/>
               </svg>"#,
            secret.display()
        );
        let path = write(dir.path(), "leak.svg", svg.as_bytes());

        let image = render_svg(&path, 10).unwrap().to_rgb8();

        assert!(image.pixels().all(|pixel| pixel.0 == [255, 255, 255]));
    }

    #[test]
    fn broken_svg_is_unidentified() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "broken.svg", b"<svg xmlns='http://www.w3.org/2000/svg'><g>");
        assert!(matches!(render_svg(&path, 64), Err(ImageOpenError::Unidentified)));
    }
}
