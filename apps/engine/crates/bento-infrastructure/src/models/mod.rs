//! Port of `bento/infrastructure/models/`.
//!
//! Packaged smart-search model manifest, license texts and the on-disk model layout.
//!
//! `manifest.json` is version-controlled and reviewed like code (`docs/design/smart-search.md` §Distribution).
//! It and the license texts are compiled into the binary (`include_str!`), copies of the files next to the
//! Python package (`apps/api/src/bento/infrastructure/models/`); keep both in sync until Python is removed.

use std::path::{Path, PathBuf};

use bento_adapters::models::filesystem_store::FilesystemModelStore;
use bento_adapters::models::manifest_catalog::ManifestModelCatalog;
use bento_domain::errors::DomainError;
use once_cell::sync::OnceCell;
use serde_json::{Map, Value};

pub const PACKAGE: &str = "bento.infrastructure.models";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const LICENSES_DIR: &str = "licenses";
pub const MODELS_DIR_NAME: &str = "models";
pub const LICENSE_URL_PATH: &str = "/api/smart-search/license";
pub const DOWNLOAD_USER_AGENT_PRODUCT: &str = "Bento";

const MANIFEST_JSON: &str = include_str!("manifest.json");

/// `(file name, text)` of everything under `licenses/`.
const LICENSE_FILES: &[(&str, &str)] = &[
    ("Apache-2.0.txt", include_str!("licenses/Apache-2.0.txt")),
    (
        "embeddinggemma-2-NOTICE.txt",
        include_str!("licenses/embeddinggemma-2-NOTICE.txt"),
    ),
    (
        "qwen3-embedding-0.6b-NOTICE.txt",
        include_str!("licenses/qwen3-embedding-0.6b-NOTICE.txt"),
    ),
];

/// A license or notice that is not shipped (Python's `FileNotFoundError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("license not found: {0}")]
pub struct LicenseNotFound(pub String);

fn is_spdx(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.chars().all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c))
}

fn shipped(name: &str) -> Option<&'static str> {
    LICENSE_FILES
        .iter()
        .find(|(file, _)| *file == name)
        .map(|(_, text)| *text)
}

pub fn packaged_manifest_data() -> Result<Map<String, Value>, DomainError> {
    match serde_json::from_str::<Value>(MANIFEST_JSON) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(DomainError {
            code: "invalid_model_spec".to_string(),
            message: "The packaged model manifest must be a JSON object".to_string(),
            details: Map::new(),
        }),
    }
}

static PACKAGED_CATALOG: OnceCell<ManifestModelCatalog> = OnceCell::new();

/// The packaged catalog, parsed once per process.
pub fn packaged_model_catalog() -> Result<ManifestModelCatalog, DomainError> {
    PACKAGED_CATALOG
        .get_or_try_init(|| ManifestModelCatalog::from_mapping(&packaged_manifest_data()?))
        .cloned()
}

/// The packaged catalog, or one read from `manifest_path` (tests, release tooling).
pub fn load_model_catalog(manifest_path: Option<&Path>) -> Result<ManifestModelCatalog, DomainError> {
    match manifest_path {
        None => packaged_model_catalog(),
        Some(path) => ManifestModelCatalog::from_path(path),
    }
}

/// `<data_dir>/models`: `<model_id>/<revision>/<file>` (+ `.part`, `.verified`, `LICENSE`).
pub fn models_root(data_dir: impl AsRef<Path>) -> PathBuf {
    data_dir.as_ref().join(MODELS_DIR_NAME)
}

pub fn model_store(data_dir: impl AsRef<Path>) -> FilesystemModelStore {
    FilesystemModelStore::new(models_root(data_dir))
}

/// The license text shipped for `spdx` (for example `Apache-2.0`).
pub fn license_text(spdx: &str) -> Result<String, LicenseNotFound> {
    if !is_spdx(spdx) {
        return Err(LicenseNotFound(spdx.to_string()));
    }
    shipped(&format!("{spdx}.txt"))
        .map(str::to_string)
        .ok_or_else(|| LicenseNotFound(spdx.to_string()))
}

/// Per-model notice (publisher, pinned source, use-policy link), or `None`.
///
/// Notices are named after the model family: `embeddinggemma-2-q8_0` → `embeddinggemma-2-NOTICE.txt`.
pub fn model_notice_text(model_id: &str) -> Option<String> {
    // `re.search(r"-q\d", model_id)`
    let quantized = model_id
        .match_indices("-q")
        .any(|(at, _)| model_id[at + 2..].chars().next().is_some_and(|c| c.is_ascii_digit()));
    let family = if quantized {
        model_id.rsplit_once("-q").map(|(head, _)| head).unwrap_or(model_id)
    } else {
        model_id
    };
    shipped(&format!("{family}-NOTICE.txt")).map(str::to_string)
}

/// Generic `User-Agent: Bento/<version>`; the download sends no other identifier.
pub fn download_user_agent(version: &str) -> String {
    let version = if version.is_empty() { "0" } else { version };
    format!("{DOWNLOAD_USER_AGENT_PRODUCT}/{version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_manifest_pins_huggingface_only() {
        let packaged = packaged_manifest_data().expect("manifest");
        let urls = &packaged["models"][0]["files"][0]["urls"];
        assert_eq!(
            urls,
            &serde_json::json!([
                "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/embeddinggemma-2-Q8_0.gguf"
            ])
        );
    }

    #[test]
    fn packaged_catalog_default_is_embeddinggemma_2_with_qwen3_fallback() {
        let catalog = load_model_catalog(None).expect("catalog");
        let default = catalog.default();
        assert_eq!(default.model_id, "embeddinggemma-2-q8_0");
        assert_eq!(default.revision, "6ea3e3a309d12a4779cfda98b8c19800d2d5da71");
        assert_eq!(default.default_dims, 768);
        assert_eq!(default.pooling.as_str(), "mean");
        assert_eq!(default.weights().size_bytes, 309_855_456);
        assert_eq!(
            default.weights().sha256,
            "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135"
        );
        assert_eq!(default.license_spdx, "Apache-2.0");
        assert_eq!(
            default.space(None, false).expect("space").id,
            "embeddinggemma-2-q8_0@6ea3e3a309d12a4779cfda98b8c19800d2d5da71/768"
        );
        let fallback = catalog.get("qwen3-embedding-0.6b-q8_0", None).expect("qwen");
        assert_eq!(fallback.pooling.as_str(), "last");
        let ids: Vec<String> = catalog.all().into_iter().map(|s| s.model_id).collect();
        assert_eq!(
            ids,
            vec![
                "embeddinggemma-2-q8_0".to_string(),
                "qwen3-embedding-0.6b-q8_0".to_string()
            ]
        );
    }

    #[test]
    fn catalog_reads_a_manifest_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = dir.path().join("manifest.json");
        std::fs::write(&good, MANIFEST_JSON).expect("write");
        assert_eq!(
            load_model_catalog(Some(&good)).expect("catalog").default().model_id,
            "embeddinggemma-2-q8_0"
        );
    }

    #[test]
    fn the_apache_license_text_and_use_policy_notice_ship_with_the_binary() {
        let text = license_text("Apache-2.0").expect("license");
        assert!(text.contains("Apache License"));
        assert!(text.contains("Version 2.0, January 2004"));
        assert!(text.contains("END OF TERMS AND CONDITIONS"));
        let notice = model_notice_text("embeddinggemma-2-q8_0").expect("notice");
        assert!(notice.contains("https://gemma.ai/resources/prohibited-use/"));
        assert!(notice.contains("6ea3e3a309d12a4779cfda98b8c19800d2d5da71"));
        assert!(model_notice_text("qwen3-embedding-0.6b-q8_0").is_some());
        assert!(license_text("../manifest").is_err());
        assert!(license_text("MIT").is_err());
    }

    #[test]
    fn paths_and_user_agent() {
        assert_eq!(models_root("/data"), Path::new("/data").join("models"));
        assert_eq!(download_user_agent("1.2.3"), "Bento/1.2.3");
        assert_eq!(download_user_agent(""), "Bento/0");
    }
}
