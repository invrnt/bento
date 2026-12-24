//! The shape of the ids of synced entities.
//!
//! Every id any Bento version made is one plain path component: `<prefix>_<32 hex>` (`asset`, `folder`, `album`,
//! `thumb`, `tpack`, `tgb`; the dated folders take their hex from a digest) and `local_<kind>_<sha256>` for blobs that
//! never leave the device. Caches and exports name directories after them, so an id a peer sends must have that shape.

use crate::errors::DomainError;

/// The width of the id columns of the catalog.
pub const MAX_ENTITY_ID_CHARS: usize = 64;
const MAX_COMPONENT_CHARS: usize = 128;
/// `cache/media/playback` holds the playback copies of every asset.
const RESERVED: [&str; 1] = ["playback"];
/// Blobs of one device's disk: their refs are never synced.
const LOCAL_BLOB_PREFIX: &str = "local_";

/// Whether `id` names one file or directory on every platform, and never one of Bento's own.
pub fn is_path_component(id: &str) -> bool {
    let plain = !id.is_empty()
        && id.len() <= MAX_COMPONENT_CHARS
        && !id.starts_with('.')
        && !id.ends_with('.')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    plain && !RESERVED.iter().any(|name| id.eq_ignore_ascii_case(name)) && !is_windows_device(id)
}

/// `CON`, `NUL`, `COM1`... name a device on Windows, whatever extension follows.
fn is_windows_device(id: &str) -> bool {
    let stem = id.split('.').next().unwrap_or(id).to_ascii_lowercase();
    match stem.as_str() {
        "con" | "prn" | "aux" | "nul" => true,
        _ => {
            stem.len() == 4
                && (stem.starts_with("com") || stem.starts_with("lpt"))
                && stem.ends_with(|digit: char| digit.is_ascii_digit())
        }
    }
}

/// Whether `id` can be the id of a synced folder, asset, album, blob, thumbnail or thumbnail pack.
pub fn is_entity_id(id: &str) -> bool {
    id.len() <= MAX_ENTITY_ID_CHARS && is_path_component(id)
}

/// Whether `id` can be the id of a synced blob: the ref of a file on somebody's disk never is.
pub fn is_remote_blob_id(id: &str) -> bool {
    is_entity_id(id) && !id.starts_with(LOCAL_BLOB_PREFIX)
}

/// `id` where a path is made from it.
pub fn path_component(id: &str) -> Result<&str, DomainError> {
    if is_path_component(id) {
        Ok(id)
    } else {
        Err(DomainError::validation_failed("The id cannot name a file", None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ids_of_every_version_are_accepted() {
        let hex = "0123456789abcdef".repeat(2);
        for prefix in ["asset", "folder", "album", "thumb", "tpack", "tgb"] {
            assert!(is_entity_id(&format!("{prefix}_{hex}")), "{prefix}");
        }
        let local = format!("local_thumbnail_{}", "a".repeat(64));
        assert!(path_component(&local).is_ok());
        assert!(!is_remote_blob_id(&local));
        assert!(!is_remote_blob_id("local_original_ab"));
        assert!(is_remote_blob_id(&format!("tgb_{hex}")));
    }

    #[test]
    fn what_is_not_one_plain_name_is_refused() {
        for id in [
            "", ".", "..", ".hidden", "a/b", "../a", "/a", "a\\b", "C:a", "a b", "a\0", "a\n", "ñ", "a.", "playback",
            "Playback", "con", "NUL.txt", "com1",
        ] {
            assert!(!is_path_component(id), "{id:?}");
            assert!(!is_entity_id(id), "{id:?}");
            assert_eq!(path_component(id).unwrap_err().code, "validation_failed");
        }
        assert!(is_entity_id(&"a".repeat(64)));
        assert!(!is_entity_id(&"a".repeat(65)));
        assert!(!is_path_component(&"a".repeat(129)));
        assert!(is_path_component("comet"));
        assert!(is_path_component("playback_1"));
    }
}
