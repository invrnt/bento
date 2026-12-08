//! Port of `bento/adapters/models/manifest_catalog.py`.
//!
//! `ModelCatalogPort` over a parsed model manifest (`infrastructure/models/manifest.json`, schema 1).

use std::collections::HashSet;
use std::path::Path;

use bento_domain::errors::DomainError;
use bento_domain::smart_search::{ModelSpec, parse_manifest};
use bento_ports::models::ModelCatalogPort;
use serde_json::{Map, Value};

const INVALID_MODEL_SPEC: &str = "invalid_model_spec";

fn invalid_model_spec(message: &str, details: Map<String, Value>) -> DomainError {
    DomainError {
        code: INVALID_MODEL_SPEC.to_string(),
        message: message.to_string(),
        details,
    }
}

/// The models one Bento release offers. Each `model_id` appears at one pinned revision; a newer
/// release that bumps the revision is what `update_available` compares against.
#[derive(Debug, Clone, PartialEq)]
pub struct ManifestModelCatalog {
    specs: Vec<ModelSpec>,
    default_model_id: String,
}

impl ManifestModelCatalog {
    pub fn new(specs: Vec<ModelSpec>, default_model_id: impl Into<String>) -> Result<Self, DomainError> {
        let default_model_id = default_model_id.into();
        if specs.is_empty() {
            return Err(invalid_model_spec(
                "A model catalog needs at least one model",
                Map::new(),
            ));
        }
        let ids: HashSet<&str> = specs.iter().map(|spec| spec.model_id.as_str()).collect();
        if !ids.contains(default_model_id.as_str()) {
            let mut details = Map::new();
            details.insert("got".to_string(), Value::String(default_model_id.clone()));
            return Err(invalid_model_spec(
                "default_model_id must name a manifest model",
                details,
            ));
        }
        Ok(Self {
            specs,
            default_model_id,
        })
    }

    pub fn from_mapping(data: &Map<String, Value>) -> Result<Self, DomainError> {
        let (specs, default_model_id) = parse_manifest(data)?;
        Self::new(specs.into_iter().collect(), default_model_id)
    }

    pub fn from_path(path: &Path) -> Result<Self, DomainError> {
        let text = std::fs::read_to_string(path).map_err(|_| {
            let mut details = Map::new();
            details.insert("error".to_string(), Value::String("OSError".to_string()));
            invalid_model_spec("Model manifest could not be read", details)
        })?;
        let data: Value = serde_json::from_str(&text).map_err(|_| {
            let mut details = Map::new();
            details.insert("error".to_string(), Value::String("JSONDecodeError".to_string()));
            invalid_model_spec("Model manifest could not be read", details)
        })?;
        match data {
            Value::Object(map) => Self::from_mapping(&map),
            _ => Err(invalid_model_spec("Model manifest must be a JSON object", Map::new())),
        }
    }

    pub fn default_model_id(&self) -> &str {
        &self.default_model_id
    }

    pub fn default(&self) -> ModelSpec {
        // `new` checked that the default model is in `specs`.
        self.get(&self.default_model_id, None)
            .unwrap_or_else(|| self.specs[0].clone())
    }

    pub fn get(&self, model_id: &str, revision: Option<&str>) -> Option<ModelSpec> {
        self.specs
            .iter()
            .find(|spec| spec.model_id == model_id && revision.is_none_or(|rev| spec.revision == rev))
            .cloned()
    }

    pub fn all(&self) -> Vec<ModelSpec> {
        self.specs.clone()
    }
}

impl ModelCatalogPort for ManifestModelCatalog {
    fn default(&self) -> ModelSpec {
        ManifestModelCatalog::default(self)
    }

    fn get(&self, model_id: &str, revision: Option<&str>) -> Option<ModelSpec> {
        ManifestModelCatalog::get(self, model_id, revision)
    }

    fn all(&self) -> Vec<ModelSpec> {
        ManifestModelCatalog::all(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = include_str!("../../../bento-infrastructure/src/models/manifest.json");

    fn manifest_map() -> Map<String, Value> {
        match serde_json::from_str::<Value>(MANIFEST).expect("manifest json") {
            Value::Object(map) => map,
            _ => panic!("manifest must be an object"),
        }
    }

    #[test]
    fn catalog_lookups_by_revision() {
        let catalog = ManifestModelCatalog::from_mapping(&manifest_map()).expect("catalog");
        assert!(
            catalog
                .get(
                    "embeddinggemma-2-q8_0",
                    Some("6ea3e3a309d12a4779cfda98b8c19800d2d5da71")
                )
                .is_some()
        );
        assert!(catalog.get("embeddinggemma-2-q8_0", Some("0000000")).is_none());
        assert!(catalog.get("unknown-model", None).is_none());
        assert_eq!(catalog.default().model_id, "embeddinggemma-2-q8_0");
        let ids: Vec<String> = catalog.all().into_iter().map(|spec| spec.model_id).collect();
        assert_eq!(
            ids,
            vec![
                "embeddinggemma-2-q8_0".to_string(),
                "qwen3-embedding-0.6b-q8_0".to_string()
            ]
        );
    }

    #[test]
    fn catalog_reads_a_manifest_file_and_rejects_bad_ones() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = dir.path().join("manifest.json");
        std::fs::write(&good, MANIFEST).expect("write");
        assert_eq!(
            ManifestModelCatalog::from_path(&good).expect("good").default().model_id,
            "embeddinggemma-2-q8_0"
        );

        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "[]").expect("write");
        assert_eq!(
            ManifestModelCatalog::from_path(&bad).expect_err("bad").code,
            INVALID_MODEL_SPEC
        );
        let missing = ManifestModelCatalog::from_path(&dir.path().join("missing.json")).expect_err("missing");
        assert_eq!(missing.code, INVALID_MODEL_SPEC);
    }

    #[test]
    fn default_must_name_a_model() {
        let catalog = ManifestModelCatalog::from_mapping(&manifest_map()).expect("catalog");
        let err = ManifestModelCatalog::new(catalog.all(), "nope").expect_err("unknown default");
        assert_eq!(err.code, INVALID_MODEL_SPEC);
        assert_eq!(
            ManifestModelCatalog::new(Vec::new(), "x").expect_err("empty").code,
            INVALID_MODEL_SPEC
        );
    }
}
