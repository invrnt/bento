//! Bento path and `id:` reference handling on the client side.
//!
//! The API is the authority on paths (`/drive/resolve`, `/drive/folders/ensure`); this module only parses
//! what the CLI needs locally: splitting a destination into parent and name, joining upload directories, and
//! rendering item paths from a parent path plus a name. Syntax rules mirror `api/cli-endpoints.md`.

use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::errors::{CliError, EXIT_USAGE};

pub const ID_PREFIX: &str = "id:";
pub const MAX_PATH_LENGTH: usize = 4096;
pub const MAX_SEGMENTS: usize = 64;

/// A path (`segments`) or a direct id; `text` is what the API receives as `path=`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BentoRef {
    pub text: String,
    pub item_id: Option<String>,
    pub segments: Vec<String>,
    pub must_be_folder: bool,
}

impl BentoRef {
    pub fn is_root(&self) -> bool {
        self.item_id.is_none() && self.segments.is_empty()
    }

    pub fn name(&self) -> String {
        self.segments.last().cloned().unwrap_or_default()
    }

    pub fn parent(&self) -> Result<BentoRef, CliError> {
        if self.item_id.is_some() {
            return Err(invalid(&self.text, "id_has_no_parent"));
        }
        let end = self.segments.len().saturating_sub(1);
        Ok(path_ref(&self.segments[..end]))
    }

    pub fn canonical(&self) -> String {
        if self.item_id.is_some() {
            return self.text.clone();
        }
        format_segments(&self.segments)
    }
}

fn invalid(text: &str, reason: &str) -> CliError {
    let mut details = Map::new();
    details.insert("path".into(), Value::String(text.to_string()));
    details.insert("reason".into(), Value::String(reason.to_string()));
    CliError::new("validation_failed", "Invalid Bento path", details, Some(EXIT_USAGE))
}

pub fn parse_ref(text: &str) -> Result<BentoRef, CliError> {
    let raw = text.trim();
    if let Some(rest) = raw.strip_prefix(ID_PREFIX) {
        let item_id = rest.trim();
        if item_id.is_empty() || item_id.contains('/') {
            return Err(invalid(text, "invalid_id"));
        }
        return Ok(BentoRef {
            text: format!("{ID_PREFIX}{item_id}"),
            item_id: Some(item_id.to_string()),
            segments: Vec::new(),
            must_be_folder: false,
        });
    }
    if raw.chars().count() > MAX_PATH_LENGTH {
        return Err(invalid(text, "too_long"));
    }
    let must_be_folder = raw.ends_with('/') && raw != "/" && !raw.is_empty();
    let body = raw.strip_prefix('/').unwrap_or(raw);
    let body = body.strip_suffix('/').unwrap_or(body);
    if body.is_empty() {
        return Ok(BentoRef {
            text: "/".into(),
            item_id: None,
            segments: Vec::new(),
            must_be_folder: false,
        });
    }
    let segments: Vec<String> = body.split('/').map(|part| part.nfc().collect::<String>()).collect();
    for segment in &segments {
        if segment.is_empty() {
            return Err(invalid(text, "empty_segment"));
        }
        if segment == "." || segment == ".." {
            return Err(invalid(text, "dot_segment"));
        }
    }
    if segments.len() > MAX_SEGMENTS {
        return Err(invalid(text, "too_long"));
    }
    let mut canonical = format_segments(&segments);
    if must_be_folder {
        canonical.push('/');
    }
    Ok(BentoRef {
        text: canonical,
        item_id: None,
        segments,
        must_be_folder,
    })
}

pub fn path_ref(segments: &[String]) -> BentoRef {
    BentoRef {
        text: format_segments(segments),
        item_id: None,
        segments: segments.to_vec(),
        must_be_folder: false,
    }
}

pub fn format_segments(segments: &[String]) -> String {
    if segments.is_empty() {
        return "/".into();
    }
    format!(
        "/{}",
        segments
            .iter()
            .map(|segment| escape_name(segment))
            .collect::<Vec<_>>()
            .join("/")
    )
}

/// Display form of a name inside a path: a literal `/` is rendered as `\/` (address it by `id:`).
pub fn escape_name(name: &str) -> String {
    name.replace('/', "\\/")
}

/// Child path of a canonical parent path (as returned by the API) and a raw item name.
pub fn join_path(parent: &str, name: &str) -> String {
    let base = if parent != "/" {
        parent.trim_end_matches('/')
    } else {
        ""
    };
    format!("{base}/{}", escape_name(name))
}

/// `base` (a path or an id: ref) plus relative directory names; used for upload destinations.
pub fn join_segments(base: &BentoRef, relative: &[String]) -> Result<BentoRef, CliError> {
    if relative.is_empty() {
        return Ok(base.clone());
    }
    if base.item_id.is_some() {
        // The API resolves `id:<folder>/A/B` only through ensure on the base path, so the
        // caller resolves the id to its canonical path first.
        return Err(invalid(&base.text, "resolve_id_first"));
    }
    let mut segments = base.segments.clone();
    segments.extend(relative.iter().map(|part| part.nfc().collect::<String>()));
    Ok(path_ref(&segments))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_paths() {
        let cases: &[(&str, &[&str], bool, &str)] = &[
            ("/", &[], false, "/"),
            ("", &[], false, "/"),
            ("Fotos/Viaje", &["Fotos", "Viaje"], false, "/Fotos/Viaje"),
            (
                "/Documentos/Facturas/2024/",
                &["Documentos", "Facturas", "2024"],
                true,
                "/Documentos/Facturas/2024",
            ),
            ("/Café", &["Café"], false, "/Café"),
        ];
        for (text, segments, folder, canonical) in cases {
            let parsed = parse_ref(text).unwrap();
            assert_eq!(parsed.segments, strings(segments));
            assert_eq!(parsed.must_be_folder, *folder);
            assert_eq!(parsed.canonical(), *canonical);
            assert!(parsed.item_id.is_none());
        }
    }

    #[test]
    fn parse_id_refs() {
        let parsed = parse_ref("id:folder_abc").unwrap();
        assert_eq!(parsed.item_id.as_deref(), Some("folder_abc"));
        assert_eq!(parsed.text, "id:folder_abc");
        assert!(!parsed.is_root());
    }

    #[test]
    fn invalid_paths_are_usage_errors() {
        let long = format!("/{}", "a/".repeat(70));
        let cases = [
            ("/a//b", "empty_segment"),
            ("/a/../b", "dot_segment"),
            ("./x", "dot_segment"),
            ("id:", "invalid_id"),
            (long.as_str(), "too_long"),
        ];
        for (text, reason) in cases {
            let error = parse_ref(text).unwrap_err();
            assert_eq!(error.exit_code, 2);
            assert_eq!(error.details["reason"], reason, "{text}");
        }
    }

    #[test]
    fn join_and_escape() {
        assert_eq!(join_path("/", "a"), "/a");
        assert_eq!(join_path("/A/B", "c.pdf"), "/A/B/c.pdf");
        assert_eq!(escape_name("AC/DC"), "AC\\/DC");
        assert_eq!(join_path("/Música", "AC/DC"), "/Música/AC\\/DC");
        let joined = join_segments(&parse_ref("/Fotos").unwrap(), &strings(&["Viaje", "Dia1"])).unwrap();
        assert_eq!(joined.canonical(), "/Fotos/Viaje/Dia1");
        assert_eq!(parse_ref("/A/B").unwrap().parent().unwrap().canonical(), "/A");
    }
}
