//! Port of `bento/domain/filenames.py`: file names safe to store and show (no directories, control characters
//! or reserved device names).

use unicode_normalization::char::is_combining_mark;

/// ext4, APFS and most other file systems cap a single name at 255 bytes, not characters.
pub const MAX_FILENAME_BYTES: usize = 255;

const ZERO_WIDTH_JOINER: char = '\u{200d}';
const EMOJI_MODIFIERS: std::ops::Range<u32> = 0x1F3FB..0x1F400;

fn is_control(c: char) -> bool {
    matches!(c, '\u{00}'..='\u{1f}' | '\u{7f}')
}

/// Last component of a POSIX path (`PurePosixPath(name).name`): empty and `.` components are ignored.
fn posix_name(path: &str) -> &str {
    path.split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .last()
        .unwrap_or("")
}

pub fn sanitize_filename(filename: &str) -> String {
    let replaced = filename.replace('\\', "/");
    let base = posix_name(&replaced);
    let without_controls: String = base.chars().filter(|c| !is_control(*c)).collect();
    let mut name = without_controls.trim().trim_matches('.').to_string();
    name = name.replace(['/', '\\'], "_");
    if name.is_empty() {
        name = "upload".to_string();
    }
    if is_reserved(&name) {
        name = format!("_{name}");
    }
    name = fit_byte_limit(&name);
    if is_reserved(&name) {
        name = fit_byte_limit(&format!("_{name}"));
    }
    name
}

fn is_reserved(name: &str) -> bool {
    let head = name.split('.').next().unwrap_or("").to_uppercase();
    match head.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            let bytes = head.as_bytes();
            bytes.len() == 4
                && (head.starts_with("COM") || head.starts_with("LPT"))
                && (b'1'..=b'9').contains(&bytes[3])
        }
    }
}

/// `PurePath.suffixes` (Python 3.12): `[]` for names ending in `.`, leading dots ignored.
fn suffixes(name: &str) -> Vec<String> {
    if name.ends_with('.') {
        return Vec::new();
    }
    let stripped = name.trim_start_matches('.');
    stripped.split('.').skip(1).map(|suffix| format!(".{suffix}")).collect()
}

/// Shorten `name` to [`MAX_FILENAME_BYTES`] UTF-8 bytes by cutting the stem and keeping the (multi-)suffix.
///
/// When the whole suffix leaves no room for the stem, its leading parts are dropped; a name whose last suffix
/// alone does not fit is cut like a name without one.
fn fit_byte_limit(name: &str) -> String {
    if name.len() <= MAX_FILENAME_BYTES {
        return name.to_string();
    }
    let mut parts = suffixes(name);
    while !parts.is_empty() {
        let suffix: String = parts.concat();
        let stem_source = &name[..name.len() - suffix.len()];
        let room = MAX_FILENAME_BYTES.saturating_sub(suffix.len());
        let stem = truncate_utf8(stem_source, room);
        if !stem.is_empty() {
            return format!("{stem}{suffix}");
        }
        parts.remove(0);
    }
    truncate_utf8(name, MAX_FILENAME_BYTES).to_string()
}

/// The longest prefix of `text` within `max_bytes` UTF-8 bytes; it never splits a character.
///
/// The cut also moves back so a base character does not lose its combining marks, emoji modifiers or zero-width
/// joined parts, unless that would leave nothing.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut size = 0;
    let mut cut = None;
    for (index, (_, c)) in chars.iter().enumerate() {
        size += c.len_utf8();
        if size > max_bytes {
            cut = Some(index);
            break;
        }
    }
    let Some(cut) = cut else {
        return text;
    };
    let mut boundary = cut;
    while boundary > 0 && (extends_previous(chars[boundary].1) || chars[boundary - 1].1 == ZERO_WIDTH_JOINER) {
        boundary -= 1;
    }
    let index = if boundary == 0 { cut } else { boundary };
    &text[..chars[index].0]
}

fn extends_previous(c: char) -> bool {
    c == ZERO_WIDTH_JOINER || EMOJI_MODIFIERS.contains(&(c as u32)) || is_combining_mark(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf8(name: &str) -> usize {
        name.len()
    }

    #[test]
    fn removes_paths_controls_and_reserved_names() {
        assert_eq!(sanitize_filename("../camera/photo.jpg"), "photo.jpg");
        assert_eq!(sanitize_filename("bad\x00name.pdf"), "badname.pdf");
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("..."), "upload");
        assert_eq!(sanitize_filename("C:\\dir\\lpt1.log"), "_lpt1.log");
        assert_eq!(sanitize_filename("dir/"), "dir");
    }

    #[test]
    fn caps_long_names_keeping_the_suffix() {
        for (stem_char, suffix) in [
            ("a", ".pdf"),
            ("é", ".pdf"),
            ("ñ", ".tar.gz"),
            ("😀", ".jpg"),
            ("😀", ".tar.gz"),
            ("中", ".backup.tar.zst"),
        ] {
            let result = sanitize_filename(&format!("{}{suffix}", stem_char.repeat(300)));
            assert!(result.ends_with(suffix));
            let stem = result.strip_suffix(suffix).unwrap();
            assert!(stem.chars().all(|c| c.to_string() == stem_char));
            assert!(utf8(&result) <= MAX_FILENAME_BYTES);
            assert!(utf8(&result) > MAX_FILENAME_BYTES - utf8(stem_char));
        }
    }

    #[test]
    fn keeps_names_at_the_byte_limit_unchanged() {
        for name in [
            format!("{}.pdf", "a".repeat(251)),
            format!("{}a.pdf", "é".repeat(125)),
            format!("{}aaa.jpg", "😀".repeat(62)),
            format!("{}.tar.gz", "ñ".repeat(124)),
        ] {
            assert_eq!(utf8(&name), MAX_FILENAME_BYTES);
            assert_eq!(sanitize_filename(&name), name);
        }
    }

    #[test]
    fn cuts_one_byte_over_the_limit_at_a_character_boundary() {
        assert_eq!(
            sanitize_filename(&format!("{}.pdf", "é".repeat(126))),
            format!("{}.pdf", "é".repeat(125))
        );
        assert_eq!(
            sanitize_filename(&format!("{}.pdf", "a".repeat(252))),
            format!("{}.pdf", "a".repeat(251))
        );
        assert_eq!(
            sanitize_filename(&format!("a{}.jpg", "😀".repeat(63))),
            format!("a{}.jpg", "😀".repeat(62))
        );
    }

    #[test]
    fn cuts_names_without_a_suffix() {
        assert_eq!(sanitize_filename(&"a".repeat(300)), "a".repeat(255));
        assert_eq!(sanitize_filename(&"😀".repeat(100)), "😀".repeat(63));
    }

    #[test]
    fn drops_leading_suffixes_that_leave_no_room_for_the_stem() {
        let long_part = "x".repeat(260);
        assert_eq!(
            sanitize_filename(&format!("photo.{long_part}.jpg")),
            format!("photo.{}.jpg", "x".repeat(245))
        );
        let name = format!("photo.{long_part}");
        assert_eq!(sanitize_filename(&name), name[..255].to_string());
    }

    #[test]
    fn does_not_split_combining_marks_or_emoji_sequences() {
        let accented = format!("{}.txt", "e\u{301}".repeat(200));
        let result = sanitize_filename(&accented);
        assert!(result.ends_with(".txt"));
        let stem = result.strip_suffix(".txt").unwrap();
        assert_eq!(stem, "e\u{301}".repeat(stem.chars().count() / 2));
        assert!(utf8(&result) <= MAX_FILENAME_BYTES);

        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let result = sanitize_filename(&format!("{}.png", family.repeat(20)));
        assert!(result.ends_with(".png"));
        let stem = result.strip_suffix(".png").unwrap();
        assert_eq!(stem, family.repeat(stem.chars().count() / family.chars().count()));
        assert!(utf8(&result) <= MAX_FILENAME_BYTES);
    }

    #[test]
    fn keeps_the_reserved_name_prefix_within_the_limit() {
        let result = sanitize_filename(&format!("CON.{}.txt", "a".repeat(300)));
        assert!(result.starts_with("_CON."));
        assert!(result.ends_with(".txt"));
        assert_eq!(utf8(&result), MAX_FILENAME_BYTES);
        assert_eq!(
            sanitize_filename(&format!("CONxyz.{}", "a".repeat(251))),
            format!("_CO.{}", "a".repeat(251))
        );
    }
}
