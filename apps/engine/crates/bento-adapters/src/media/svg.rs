//! SVG rasterization (resvg) for thumbnails, previews and OCR.
//!
//! `image/svg+xml` files are images, so they reach the thumbnail and OCR jobs, but the raster decoders of
//! [`super::image_formats`] cannot read vector graphics. They are drawn here instead, on a white background (SVG
//! art is often black on transparent, which would turn black in a JPEG), with their longest side scaled to the
//! requested size.
//!
//! Text is drawn with the system fonts. SVG editors name fonts that many systems lack (Helvetica, Arial, Times New
//! Roman) and usvg's own fallbacks are Times New Roman and Arial, so on most Linux desktops text would vanish. Family
//! names are therefore matched case-insensitively, well-known names map to their generic family, and the generic
//! families point at fonts that are installed (DejaVu, Liberation, Noto, ... or, failing those, any font).
//!
//! Safety: the file is size-capped before parsing, `<image>` elements may only embed `data:` URLs (never a path on
//! disk: an SVG must not read other local files into its preview), and usvg bounds the element nesting depth.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use image::{DynamicImage, RgbaImage};
use resvg::tiny_skia::{Color, Pixmap, Transform};
use resvg::usvg::fontdb::{self, Database};
use resvg::usvg::{
    self, Font, FontData, FontFamily, FontKey, FontResolver, FontdbResolver, ImageHrefResolver, Options, Resolvers,
    Tree,
};

use super::image_formats::{ImageOpenError, read_bounded};

/// Largest SVG (or SVGZ) file rasterized.
pub const MAX_SVG_BYTES: u64 = 32 * 1024 * 1024;
/// Bytes read to recognise an SVG document (XML declaration, comments and a DOCTYPE may come before `<svg`).
const SNIFF_BYTES: usize = 4096;

/// System fonts, loaded once and only when an SVG first draws text.
static FONTS: LazyLock<SystemFonts> = LazyLock::new(|| SystemFonts::new(load_system_fonts));

fn load_system_fonts() -> Database {
    let mut db = Database::new();
    db.load_system_fonts();
    db
}

const SANS_SERIF_FONTS: &[&str] = &[
    "Arial",
    "Helvetica",
    "Liberation Sans",
    "DejaVu Sans",
    "Noto Sans",
    "Segoe UI",
    "Roboto",
    "Open Sans",
    "Cantarell",
    "FreeSans",
    "Inter",
];
const SERIF_FONTS: &[&str] = &[
    "Times New Roman",
    "Times",
    "Liberation Serif",
    "DejaVu Serif",
    "Noto Serif",
    "Georgia",
    "FreeSerif",
];
const MONOSPACE_FONTS: &[&str] = &[
    "Courier New",
    "Courier",
    "Liberation Mono",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Consolas",
    "Menlo",
    "FreeMono",
];

/// The generic family a font name stands for when that font is not installed.
fn generic_alias(name: &str) -> Option<FontFamily> {
    Some(match name {
        "sans-serif" | "sans serif" | "sans" | "helvetica" | "helvetica neue" | "arial" | "verdana" | "tahoma"
        | "segoe ui" | "system-ui" | "calibri" => FontFamily::SansSerif,
        "serif" | "times" | "times new roman" | "georgia" | "cambria" => FontFamily::Serif,
        "monospace" | "courier" | "courier new" | "consolas" | "menlo" | "monaco" => FontFamily::Monospace,
        "cursive" => FontFamily::Cursive,
        "fantasy" => FontFamily::Fantasy,
        _ => return None,
    })
}

/// A [`FontResolver`] over a font database whose generic families are fonts it really has.
struct SystemFonts {
    state: LazyLock<FontState, Box<dyn FnOnce() -> FontState + Send>>,
}

struct FontState {
    db: Arc<Database>,
    /// Installed family names by lowercase name.
    names: HashMap<String, String>,
    keys: HashMap<fontdb::ID, FontKey>,
    /// Fallback per character and face loading, over the same database (same face order, so the same keys).
    inner: FontdbResolver,
}

impl SystemFonts {
    fn new(load: impl FnOnce() -> Database + Send + 'static) -> Self {
        Self {
            state: LazyLock::new(Box::new(move || FontState::new(load()))),
        }
    }
}

impl FontState {
    fn new(mut db: Database) -> Self {
        let mut names = HashMap::new();
        for face in db.faces() {
            for (name, _) in &face.families {
                names.entry(name.to_lowercase()).or_insert_with(|| name.clone());
            }
        }
        // fontconfig's preferred generic fonts (or fontdb's defaults) are kept when they are installed.
        let installed = |family: fontdb::Family| {
            let name = db.family_name(&family).to_lowercase();
            names.get(&name).cloned()
        };
        let pick = |candidates: &[&str]| {
            candidates
                .iter()
                .find_map(|candidate| names.get(&candidate.to_lowercase()).cloned())
        };
        let any = db
            .faces()
            .next()
            .and_then(|face| face.families.first())
            .map(|(name, _)| name.clone());
        let sans = installed(fontdb::Family::SansSerif)
            .or_else(|| pick(SANS_SERIF_FONTS))
            .or_else(|| any.clone());
        let serif = installed(fontdb::Family::Serif)
            .or_else(|| pick(SERIF_FONTS))
            .or_else(|| sans.clone());
        let monospace = installed(fontdb::Family::Monospace)
            .or_else(|| pick(MONOSPACE_FONTS))
            .or_else(|| sans.clone());
        let cursive = installed(fontdb::Family::Cursive).or_else(|| sans.clone());
        let fantasy = installed(fontdb::Family::Fantasy).or_else(|| sans.clone());
        if let Some(sans) = sans {
            db.set_sans_serif_family(sans);
        }
        if let Some(serif) = serif {
            db.set_serif_family(serif);
        }
        if let Some(monospace) = monospace {
            db.set_monospace_family(monospace);
        }
        if let Some(cursive) = cursive {
            db.set_cursive_family(cursive);
        }
        if let Some(fantasy) = fantasy {
            db.set_fantasy_family(fantasy);
        }
        let db = Arc::new(db);
        let keys = db
            .faces()
            .enumerate()
            .map(|(index, face)| (face.id, FontKey(index as u64)))
            .collect();
        let shared = Arc::clone(&db);
        Self {
            db,
            names,
            keys,
            inner: FontdbResolver::new(move || shared),
        }
    }

    /// The families to query for `requested`, in order, ending with sans-serif then serif.
    fn families<'a>(&'a self, requested: &'a [FontFamily]) -> Vec<fontdb::Family<'a>> {
        let mut families = Vec::with_capacity(requested.len() + 2);
        for family in requested {
            families.push(match family {
                FontFamily::Serif => fontdb::Family::Serif,
                FontFamily::SansSerif => fontdb::Family::SansSerif,
                FontFamily::Cursive => fontdb::Family::Cursive,
                FontFamily::Fantasy => fontdb::Family::Fantasy,
                FontFamily::Monospace => fontdb::Family::Monospace,
                FontFamily::Named(name) => {
                    let lower = name.trim().to_lowercase();
                    match (self.names.get(&lower), generic_alias(&lower)) {
                        (Some(installed), _) => fontdb::Family::Name(installed),
                        (None, Some(FontFamily::Serif)) => fontdb::Family::Serif,
                        (None, Some(FontFamily::Monospace)) => fontdb::Family::Monospace,
                        (None, Some(_)) => fontdb::Family::SansSerif,
                        (None, None) => continue,
                    }
                }
            });
        }
        families.push(fontdb::Family::SansSerif);
        families.push(fontdb::Family::Serif);
        families
    }
}

impl FontResolver for SystemFonts {
    fn select_font(&self, font: &Font) -> Option<FontKey> {
        let state = &*self.state;
        let families = state.families(font.families());
        let query = fontdb::Query {
            families: &families,
            weight: fontdb::Weight(font.weight()),
            stretch: font.stretch().into(),
            style: font.style().into(),
        };
        state.db.query(&query).and_then(|id| state.keys.get(&id).copied())
    }

    fn select_fallback(&self, c: char, font: &Font, used: &[FontKey]) -> Option<FontKey> {
        self.state.inner.select_fallback(c, font, used)
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        self.state.inner.load(key)
    }
}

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
    render_with_fonts(path, max_side, &*FONTS)
}

fn render_with_fonts(path: &Path, max_side: u32, fonts: &dyn FontResolver) -> Result<DynamicImage, ImageOpenError> {
    let data = read_bounded(path, MAX_SVG_BYTES)?
        .ok_or_else(|| ImageOpenError::Decode(format!("SVG larger than {MAX_SVG_BYTES} bytes")))?;
    let tree = parse(&data, fonts)?;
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

fn parse(data: &[u8], fonts: &dyn FontResolver) -> Result<Tree, ImageOpenError> {
    let resolvers = Resolvers {
        image_href: ImageHrefResolver {
            resolve_data: ImageHrefResolver::default_data_resolver(),
            // Never follow an href to a file: only embedded (`data:`) images are drawn.
            resolve_string: Box::new(|_, _, _| None),
        },
        font: fonts,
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
    fn font_names_match_installed_fonts_or_their_generic_family() {
        let fonts = SystemFonts::new(load_system_fonts);
        let state = &*fonts.state;
        let Some((lower, installed)) = state.names.iter().next() else {
            return; // No system fonts on this machine: nothing to match.
        };
        let requested = vec![
            FontFamily::Named(lower.to_uppercase()),
            FontFamily::Named("Helvetica".into()),
            FontFamily::Named("sans-Serif".into()),
            FontFamily::Named("Courier New".into()),
            FontFamily::Named("No Such Font 123".into()),
        ];

        let families = state.families(&requested);

        let expected_helvetica = match state.names.get("helvetica") {
            Some(name) => fontdb::Family::Name(name),
            None => fontdb::Family::SansSerif,
        };
        assert_eq!(families[0], fontdb::Family::Name(installed));
        assert_eq!(families[1], expected_helvetica);
        assert_eq!(families[2], fontdb::Family::SansSerif);
        assert_eq!(
            families.len(),
            6,
            "the unknown name is dropped, sans-serif and serif close the list"
        );
        assert_eq!(families[4..], [fontdb::Family::SansSerif, fontdb::Family::Serif]);
    }

    /// The fonts of the usual font folders, without fontconfig: generic families keep fontdb's defaults (Times New
    /// Roman, Arial), which Linux machines rarely have.
    fn fonts_without_fontconfig() -> Database {
        let mut db = Database::new();
        for dir in [
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/System/Library/Fonts",
            "C:\\Windows\\Fonts",
        ] {
            db.load_fonts_dir(dir);
        }
        db
    }

    #[test]
    fn text_in_fonts_this_system_lacks_is_still_drawn() {
        let fonts = SystemFonts::new(fonts_without_fontconfig);
        if fonts.state.names.is_empty() {
            return; // No fonts on this machine.
        }
        let dir = tempfile::tempdir().unwrap();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="60">
              <text x="10" y="45" font-size="40" style="font-family: &quot;No Such Font&quot;, &quot;sans-Serif&quot;">Bento</text>
            </svg>"#;
        let path = write(dir.path(), "label.svg", svg.as_bytes());

        let image = render_with_fonts(&path, 200, &fonts).unwrap().to_rgb8();

        let dark = image
            .pixels()
            .filter(|pixel| pixel.0.iter().all(|channel| *channel < 128))
            .count();
        assert!(dark > 100, "only {dark} dark pixels: the text was not drawn");
    }

    #[test]
    fn broken_svg_is_unidentified() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "broken.svg", b"<svg xmlns='http://www.w3.org/2000/svg'><g>");
        assert!(matches!(render_svg(&path, 64), Err(ImageOpenError::Unidentified)));
    }
}
