//! Port of `bento/domain/photo_layout.py`.

use std::collections::HashSet;

use chrono::{Datelike, NaiveDate};
use sha2::{Digest, Sha256};

use crate::drive_paths::casefold;

pub const PHOTOS_ROOT_NAME: &str = "Fotos";
pub const MONTH_NAMES_ES: [&str; 12] = [
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];

/// Same prefix as `new_id("folder")` in adapters/repositories/folders.
const FOLDER_ID_PREFIX: &str = "folder";
const ID_NAMESPACE: &str = "bento/photo-layout/v1/";

crate::str_enum! {
    pub enum Placement {
        Auto = "auto",
        Manual = "manual",
    }
}

impl Default for Placement {
    fn default() -> Self {
        Placement::Auto
    }
}

fn folder_id(key: &str) -> String {
    let digest = hex::encode(Sha256::digest(format!("{ID_NAMESPACE}{key}").as_bytes()));
    format!("{FOLDER_ID_PREFIX}_{}", &digest[..32])
}

pub fn photo_folder_names(local_date: NaiveDate) -> (String, String, String) {
    let year = format!("{:04}", local_date.year());
    let month_index = local_date.month0() as usize;
    let month = format!("{year}-{:02} {}", local_date.month(), MONTH_NAMES_ES[month_index]);
    (PHOTOS_ROOT_NAME.to_string(), year, month)
}

pub fn photo_folder_ids(local_date: NaiveDate) -> (String, String, String) {
    let year = format!("{:04}", local_date.year());
    (
        folder_id("root"),
        folder_id(&year),
        folder_id(&format!("{year}-{:02}", local_date.month())),
    )
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot != name.len() - 1 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

pub fn unique_filename<I, S>(name: &str, taken: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let used: HashSet<String> = taken.into_iter().map(|item| casefold(item.as_ref())).collect();
    if !used.contains(&casefold(name)) {
        return name.to_string();
    }
    let (stem, extension) = split_extension(name);
    let mut counter = 2_u64;
    loop {
        let candidate = format!("{stem} ({counter}){extension}");
        if !used.contains(&casefold(&candidate)) {
            return candidate;
        }
        counter += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn sha_id(key: &str) -> String {
        format!("folder_{}", &hex::encode(Sha256::digest(key.as_bytes()))[..32])
    }

    #[test]
    fn folder_names() {
        assert_eq!(PHOTOS_ROOT_NAME, "Fotos");
        assert_eq!(
            photo_folder_names(date(2026, 11, 29)),
            ("Fotos".into(), "2026".into(), "2026-11 noviembre".into())
        );
        assert_eq!(
            photo_folder_names(date(2024, 1, 1)),
            ("Fotos".into(), "2024".into(), "2024-01 enero".into())
        );
        assert_eq!(MONTH_NAMES_ES.len(), 12);
        assert_eq!(MONTH_NAMES_ES[8], "septiembre");
    }

    #[test]
    fn folder_ids_are_deterministic_and_shaped_like_new_ids() {
        let (root, year, month) = photo_folder_ids(date(2026, 11, 29));
        assert_eq!(
            photo_folder_ids(date(2026, 11, 1)),
            (root.clone(), year.clone(), month.clone())
        );
        for value in [&root, &year, &month] {
            assert_eq!(value.len(), "folder_".len() + 32);
            assert!(value.starts_with("folder_"));
            assert!(
                value["folder_".len()..]
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            );
        }
        assert_eq!(month, sha_id("bento/photo-layout/v1/2026-11"));
        assert_eq!(root, sha_id("bento/photo-layout/v1/root"));
        assert_eq!(year, sha_id("bento/photo-layout/v1/2026"));
    }

    #[test]
    fn folder_ids_differ_per_month_and_year() {
        let a = photo_folder_ids(date(2026, 11, 1));
        let b = photo_folder_ids(date(2026, 12, 1));
        let c = photo_folder_ids(date(2025, 11, 1));
        assert!(a.0 == b.0 && b.0 == c.0);
        assert!(a.1 == b.1 && b.1 != c.1);
        let months: HashSet<_> = [a.2, b.2, c.2].into_iter().collect();
        assert_eq!(months.len(), 3);
    }

    #[test]
    fn unique_filename_cases() {
        let cases: &[(&str, &[&str], &str)] = &[
            ("a.jpg", &[], "a.jpg"),
            ("a.jpg", &["a.jpg"], "a (2).jpg"),
            ("a.jpg", &["a.jpg", "a (2).jpg"], "a (3).jpg"),
            ("A.JPG", &["a.jpg"], "A (2).JPG"),
            ("a.jpg", &["A.JPG", "A (2).jpg"], "a (3).jpg"),
            ("PXL_1.MP.jpg", &["PXL_1.MP.jpg"], "PXL_1.MP (2).jpg"),
            ("notes", &["notes"], "notes (2)"),
            (".hidden", &[".hidden"], ".hidden (2)"),
            ("trailing.", &["trailing."], "trailing. (2)"),
            ("b.jpg", &["a.jpg"], "b.jpg"),
        ];
        for (name, taken, expected) in cases {
            assert_eq!(unique_filename(name, taken.iter()), *expected, "{name}");
        }
    }

    #[test]
    fn placement_values() {
        assert_eq!(Placement::Auto.as_str(), "auto");
        assert_eq!(Placement::Manual.as_str(), "manual");
    }
}
