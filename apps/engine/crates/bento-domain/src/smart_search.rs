//! Smart search (search by meaning) domain: model specs, embedding spaces, the activation state machine, the
//! chunker and Matryoshka truncation.
//!
//! Pure: no IO. Contract: `docs/api/smart-search-contract.md`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::errors::DomainError;
use crate::indexing::IndexProviderState;
use crate::search_terms::{is_alpha_char, is_digit_char, is_space_char, is_symbol_category, strip_ws};
use crate::str_enum;
use crate::sync_codec::{ConversionError, coerce_float, coerce_int, display_str};

pub type Vector = Vec<f64>;

static SHA256_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\A[0-9a-f]{64}\n?\z").expect("valid sha256 regex"));
static ID_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\A[a-z0-9][a-z0-9._-]{0,63}\n?\z").expect("valid id regex"));
static REVISION_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\A[0-9a-f]{7,40}\n?\z").expect("valid revision regex"));

// --------------------------------------------------------------------------------------
// Errors

pub const INVALID_MODEL_SPEC: &str = "invalid_model_spec";
pub const INVALID_EMBEDDING_SPACE: &str = "invalid_embedding_space";
pub const UNSUPPORTED_MODALITY: &str = "unsupported_modality";
pub const ILLEGAL_SMART_SEARCH_TRANSITION: &str = "illegal_smart_search_transition";
pub const INVALID_STATUS: &str = "invalid_status";
pub const INVALID_PROGRESS: &str = "invalid_progress";

impl DomainError {
    /// A smart search error with `code` and `message`.
    pub fn smart_search(code: impl Into<String>, message: impl Into<String>) -> Self {
        DomainError::new(code, message, Map::new())
    }

    /// An invalid model spec.
    pub fn invalid_model_spec(message: impl Into<String>, details: Map<String, Value>) -> Self {
        DomainError::new(INVALID_MODEL_SPEC, message, details)
    }

    /// An invalid embedding space.
    pub fn invalid_embedding_space(message: impl Into<String>, details: Map<String, Value>) -> Self {
        DomainError::new(INVALID_EMBEDDING_SPACE, message, details)
    }

    /// A modality the model does not support.
    pub fn unsupported_modality(space_id: impl Into<String>, modality: impl Into<String>) -> Self {
        let (space_id, modality): (String, String) = (space_id.into(), modality.into());
        DomainError::new(
            UNSUPPORTED_MODALITY,
            "The active embedding space does not support this input",
            crate::details! {"space_id" => space_id, "modality" => modality},
        )
    }

    /// A smart search state transition that is not allowed.
    pub fn illegal_smart_search_transition(state: SmartSearchState, event: SmartSearchEventKind) -> Self {
        DomainError::new(
            ILLEGAL_SMART_SEARCH_TRANSITION,
            "This smart search action is not allowed in the current state",
            crate::details! {"state" => state.as_str(), "event" => event.as_str()},
        )
    }
}

fn model_error(message: &str, key: &str, value: Value) -> DomainError {
    let mut details = Map::new();
    details.insert(key.to_string(), value);
    DomainError::invalid_model_spec(message, details)
}

/// A non-positive chunking budget or batch size.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidArgumentError(pub &'static str);

// --------------------------------------------------------------------------------------
// Model spec and manifest

str_enum! {
    pub enum Modality {
        Text = "text",
        Image = "image",
    }
}

str_enum! {
    pub enum Pooling {
        Mean = "mean",
        Last = "last",
        Cls = "cls",
    }
}

str_enum! {
    pub enum ModelFileRole {
        Weights = "weights",
        Mmproj = "mmproj",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFile {
    pub name: String,
    pub role: ModelFileRole,
    pub urls: Vec<String>,
    pub size_bytes: i64,
    pub sha256: String,
}

impl ModelFile {
    pub fn new(
        name: impl Into<String>,
        role: ModelFileRole,
        urls: Vec<String>,
        size_bytes: i64,
        sha256: impl Into<String>,
    ) -> Result<Self, DomainError> {
        let file = Self {
            name: name.into(),
            role,
            urls,
            size_bytes,
            sha256: sha256.into(),
        };
        file.validate()?;
        Ok(file)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        let name = || Value::from(self.name.clone());
        if self.name.is_empty() || self.name.contains('/') || self.name.contains('\\') || self.name.starts_with('.') {
            return Err(model_error("Model file name must be a plain file name", "name", name()));
        }
        if self.urls.is_empty() {
            return Err(model_error("Model file needs at least one URL", "name", name()));
        }
        if self.urls.iter().any(|url| !url.starts_with("https://")) {
            return Err(model_error("Model file URLs must use https", "name", name()));
        }
        if self.size_bytes <= 0 {
            return Err(model_error("Model file size must be positive", "name", name()));
        }
        if !SHA256_RE.is_match(&self.sha256) {
            return Err(model_error(
                "Model file sha256 must be 64 lowercase hex chars",
                "name",
                name(),
            ));
        }
        Ok(())
    }
}

/// One managed model at one pinned revision (a manifest entry).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub model_id: String,
    pub revision: String,
    pub display_name: String,
    pub license_spdx: String,
    pub source_url: String,
    pub files: Vec<ModelFile>,
    pub native_dims: i64,
    pub matryoshka_dims: Vec<i64>,
    pub default_dims: i64,
    pub pooling: Pooling,
    pub context_tokens: i64,
    pub ubatch_tokens: i64,
    pub query_template: String,
    pub document_template: String,
    pub modalities: BTreeSet<Modality>,
    pub chunk_tokens: i64,
    /// Calibrated cosine floor per Matryoshka dims (`min_similarity_for`); dims without one use
    /// `DEFAULT_MIN_SIMILARITY`.
    pub min_similarity: Vec<(i64, f64)>,
    /// Semantic hits more than this below the query's best hit are dropped too (`semantic_cutoff`).
    pub similarity_margin: Option<f64>,
}

impl ModelSpec {
    /// `self` after the construction-time invariant checks.
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        let id = || Value::from(self.model_id.clone());
        if !ID_RE.is_match(&self.model_id) {
            return Err(model_error("model_id must be lowercase kebab/dot id", "model_id", id()));
        }
        if !REVISION_RE.is_match(&self.revision) {
            return Err(model_error(
                "revision must be a hex commit id",
                "revision",
                Value::from(self.revision.clone()),
            ));
        }
        if self.license_spdx.is_empty() {
            return Err(model_error("license_spdx is required", "model_id", id()));
        }
        if self
            .files
            .iter()
            .filter(|file| file.role == ModelFileRole::Weights)
            .count()
            != 1
        {
            return Err(model_error("A model needs exactly one weights file", "model_id", id()));
        }
        if self
            .files
            .iter()
            .map(|file| file.name.as_str())
            .collect::<HashSet<_>>()
            .len()
            != self.files.len()
        {
            return Err(model_error("Model file names must be unique", "model_id", id()));
        }
        if !self.matryoshka_dims.contains(&self.native_dims) {
            return Err(model_error(
                "matryoshka_dims must include native_dims",
                "model_id",
                id(),
            ));
        }
        if self
            .matryoshka_dims
            .iter()
            .any(|dims| *dims <= 0 || *dims > self.native_dims)
        {
            return Err(model_error(
                "matryoshka_dims must be in 1..native_dims",
                "model_id",
                id(),
            ));
        }
        if !self.matryoshka_dims.contains(&self.default_dims) {
            return Err(model_error("default_dims must be a matryoshka dim", "model_id", id()));
        }
        if !self.query_template.contains("{q}") {
            return Err(model_error("query_template must contain {q}", "model_id", id()));
        }
        if !self.document_template.contains("{text}") {
            return Err(model_error("document_template must contain {text}", "model_id", id()));
        }
        if !self.modalities.contains(&Modality::Text) {
            return Err(model_error("Every managed model embeds text", "model_id", id()));
        }
        if !(0 < self.chunk_tokens
            && self.chunk_tokens <= self.ubatch_tokens
            && self.ubatch_tokens <= self.context_tokens)
        {
            return Err(model_error(
                "Need 0 < chunk_tokens <= ubatch_tokens <= context_tokens",
                "model_id",
                id(),
            ));
        }
        let floor_dims: Vec<i64> = self.min_similarity.iter().map(|(dims, _)| *dims).collect();
        if floor_dims.iter().collect::<HashSet<_>>().len() != floor_dims.len()
            || floor_dims.iter().any(|dims| !self.matryoshka_dims.contains(dims))
        {
            return Err(model_error(
                "min_similarity keys must be distinct matryoshka dims",
                "model_id",
                id(),
            ));
        }
        if self.min_similarity.iter().any(|(_, value)| !(0.0..1.0).contains(value)) {
            return Err(model_error("min_similarity values must be in [0, 1)", "model_id", id()));
        }
        if let Some(margin) = self.similarity_margin
            && !(margin > 0.0 && margin <= 1.0)
        {
            return Err(model_error("similarity_margin must be in (0, 1]", "model_id", id()));
        }
        Ok(())
    }

    /// The single weights file (validated specs always have one).
    pub fn weights(&self) -> &ModelFile {
        self.files
            .iter()
            .find(|file| file.role == ModelFileRole::Weights)
            .or_else(|| self.files.first())
            .expect("a validated model spec has a weights file")
    }

    /// Optional multimodal projector (`mmproj`) file for image search in the same vector space.
    pub fn mmproj(&self) -> Option<&ModelFile> {
        self.files.iter().find(|file| file.role == ModelFileRole::Mmproj)
    }

    /// Bytes the person downloads to turn on text smart search.
    pub fn text_bytes(&self) -> i64 {
        self.weights().size_bytes
    }

    /// Extra bytes the person downloads to turn on image smart search, if the model ships an `mmproj`.
    pub fn image_bytes(&self) -> Option<i64> {
        self.mmproj().map(|file| file.size_bytes)
    }

    /// The cosine below which a vector hit in this model's `dims` space is not a match.
    pub fn min_similarity_for(&self, dims: i64) -> f64 {
        // The last pair of equal dims wins.
        self.min_similarity
            .iter()
            .rev()
            .find(|(key, _)| *key == dims)
            .map_or(DEFAULT_MIN_SIMILARITY, |(_, value)| *value)
    }

    pub fn validate_dims(&self, dims: i64) -> Result<i64, DomainError> {
        if !self.matryoshka_dims.contains(&dims) {
            return Err(DomainError::invalid_model_spec(
                "Unsupported embedding dimensions for this model",
                crate::details! {
                    "model_id" => self.model_id.clone(),
                    "dims" => dims,
                    "allowed" => self.matryoshka_dims.clone(),
                },
            ));
        }
        Ok(dims)
    }

    pub fn space(&self, dims: Option<i64>, with_images: bool) -> Result<EmbeddingSpace, DomainError> {
        let chosen = self.validate_dims(dims.unwrap_or(self.default_dims))?;
        let mut modalities = BTreeSet::from([Modality::Text]);
        if with_images {
            if !self.modalities.contains(&Modality::Image) {
                return Err(DomainError::unsupported_modality(
                    format!("{}@{}", self.model_id, self.revision),
                    Modality::Image.as_str(),
                ));
            }
            modalities.insert(Modality::Image);
        }
        EmbeddingSpace::new(
            space_id_for(&self.model_id, &self.revision, chosen),
            self.model_id.clone(),
            self.revision.clone(),
            chosen,
            modalities,
        )
    }

    pub fn format_query(&self, query: &str) -> String {
        self.query_template.replace("{q}", strip_ws(query))
    }

    pub fn format_document(&self, text: &str, title: Option<&str>) -> String {
        let clean_title = strip_ws(title.unwrap_or(""));
        let clean_title = if clean_title.is_empty() { "none" } else { clean_title };
        self.document_template
            .replace("{title}", clean_title)
            .replace("{text}", text)
    }
}

pub const MANIFEST_SCHEMA_VERSION: i64 = 1;

/// Cosine floor for spaces with no calibrated `min_similarity` (other models, `mock`, legacy vectors). Low on
/// purpose: it drops unrelated vectors without risking an uncalibrated model's real matches.
pub const DEFAULT_MIN_SIMILARITY: f64 = 0.30;

/// Parse `infrastructure/models/manifest.json` content.
///
/// Returns the specs and the recommended (default) model id.
pub fn parse_manifest(data: &Map<String, Value>) -> Result<(Vec<ModelSpec>, String), DomainError> {
    if !crate::sync_codec::eq_int(data.get("schema_version"), MANIFEST_SCHEMA_VERSION) {
        return Err(model_error(
            "Unsupported manifest schema_version",
            "got",
            data.get("schema_version").cloned().unwrap_or(Value::Null),
        ));
    }
    let raw_models = match data.get("models") {
        Some(Value::Array(items)) if !items.is_empty() => items,
        _ => {
            return Err(DomainError::invalid_model_spec(
                "Manifest needs a non-empty models list",
                Map::new(),
            ));
        }
    };
    let specs = raw_models.iter().map(parse_model).collect::<Result<Vec<_>, _>>()?;
    let keys: Vec<(&str, &str)> = specs
        .iter()
        .map(|spec| (spec.model_id.as_str(), spec.revision.as_str()))
        .collect();
    if keys.iter().collect::<HashSet<_>>().len() != keys.len() {
        return Err(DomainError::invalid_model_spec(
            "Duplicate model_id@revision in manifest",
            Map::new(),
        ));
    }
    let default_id = data.get("default_model_id").cloned().unwrap_or(Value::Null);
    match default_id.as_str() {
        Some(id) if specs.iter().any(|spec| spec.model_id == id) => Ok((specs, id.to_string())),
        _ => Err(model_error(
            "default_model_id must name a manifest model",
            "got",
            default_id,
        )),
    }
}

/// Why an entry could not be read (the error class name).
#[derive(Debug, Clone, Copy)]
enum EntryError {
    Key,
    Conversion(ConversionError),
    Spec,
}

impl From<ConversionError> for EntryError {
    fn from(error: ConversionError) -> Self {
        EntryError::Conversion(error)
    }
}

fn field<'a>(entry: &'a Map<String, Value>, key: &str) -> Result<&'a Value, EntryError> {
    entry.get(key).ok_or(EntryError::Key)
}

fn items(value: &Value) -> Result<&Vec<Value>, EntryError> {
    value.as_array().ok_or(EntryError::Conversion(ConversionError::Type))
}

fn enum_value<T: std::str::FromStr>(value: &Value) -> Result<T, EntryError> {
    value
        .as_str()
        .and_then(|text| text.parse().ok())
        .ok_or(EntryError::Conversion(ConversionError::Value))
}

fn parse_model(entry: &Value) -> Result<ModelSpec, DomainError> {
    let Some(entry) = entry.as_object() else {
        return Err(DomainError::invalid_model_spec(
            "Manifest model entries must be objects",
            Map::new(),
        ));
    };
    let mut post_init_error: Option<DomainError> = None;
    let mut read = || -> Result<ModelSpec, EntryError> {
        let mut files = Vec::new();
        for file in items(field(entry, "files")?)? {
            let file = file.as_object().ok_or(EntryError::Conversion(ConversionError::Type))?;
            let parsed = ModelFile {
                name: display_str(field(file, "name")?),
                role: enum_value(field(file, "role")?)?,
                urls: items(field(file, "urls")?)?.iter().map(display_str).collect(),
                size_bytes: coerce_int(field(file, "size_bytes")?)?,
                sha256: display_str(field(file, "sha256")?),
            };
            if let Err(error) = parsed.validate() {
                post_init_error = Some(error);
                return Err(EntryError::Spec);
            }
            files.push(parsed);
        }
        // Fields are validated in this order; the first failure names the error.
        let model_id = display_str(field(entry, "model_id")?);
        let revision = display_str(field(entry, "revision")?);
        let display_name = display_str(field(entry, "display_name")?);
        let license_spdx = display_str(field(entry, "license_spdx")?);
        let source_url = display_str(field(entry, "source_url")?);
        let native_dims = coerce_int(field(entry, "native_dims")?)?;
        let matryoshka_dims = items(field(entry, "matryoshka_dims")?)?
            .iter()
            .map(coerce_int)
            .collect::<Result<Vec<_>, _>>()?;
        let default_dims = coerce_int(field(entry, "default_dims")?)?;
        let pooling = enum_value(field(entry, "pooling")?)?;
        let context_tokens = coerce_int(field(entry, "context_tokens")?)?;
        let ubatch_tokens = coerce_int(field(entry, "ubatch_tokens")?)?;
        let query_template = display_str(field(entry, "query_template")?);
        let document_template = display_str(field(entry, "document_template")?);
        let modalities = match entry.get("modalities") {
            None => BTreeSet::from([Modality::Text]),
            Some(value) => items(value)?
                .iter()
                .map(enum_value)
                .collect::<Result<BTreeSet<_>, _>>()?,
        };
        let chunk_tokens = match entry.get("chunk_tokens") {
            None => 512,
            Some(value) => coerce_int(value)?,
        };
        // `min_similarity`: an object, or a list of 2-item pairs (last key wins).
        let raw_pairs: Vec<(Value, &Value)> = match entry.get("min_similarity") {
            None => Vec::new(),
            Some(Value::Object(map)) => map
                .iter()
                .map(|(dims, value)| (Value::from(dims.as_str()), value))
                .collect(),
            Some(Value::Array(pairs)) => {
                let mut deduped: Vec<(Value, &Value)> = Vec::new();
                for pair in pairs {
                    let Some([key, value]) = pair.as_array().map(Vec::as_slice) else {
                        return Err(EntryError::Conversion(ConversionError::Value));
                    };
                    match deduped.iter_mut().find(|(existing, _)| existing == key) {
                        Some(slot) => slot.1 = value,
                        None => deduped.push((key.clone(), value)),
                    }
                }
                deduped
            }
            Some(_) => return Err(EntryError::Conversion(ConversionError::Type)),
        };
        let mut min_similarity = raw_pairs
            .iter()
            .map(|(dims, value)| Ok((coerce_int(dims)?, coerce_float(value)?)))
            .collect::<Result<Vec<(i64, f64)>, ConversionError>>()?;
        min_similarity.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let similarity_margin = match entry.get("similarity_margin") {
            None | Some(Value::Null) => None,
            Some(value) => Some(coerce_float(value)?),
        };
        Ok(ModelSpec {
            model_id,
            revision,
            display_name,
            license_spdx,
            source_url,
            files,
            native_dims,
            matryoshka_dims,
            default_dims,
            pooling,
            context_tokens,
            ubatch_tokens,
            query_template,
            document_template,
            modalities,
            chunk_tokens,
            min_similarity,
            similarity_margin,
        })
    };
    match read() {
        Ok(spec) => spec.checked(),
        Err(EntryError::Spec) => Err(post_init_error
            .unwrap_or_else(|| DomainError::invalid_model_spec("Malformed manifest model entry", Map::new()))),
        Err(error) => {
            let name = match error {
                EntryError::Key => "KeyError",
                EntryError::Conversion(conversion) => conversion.type_name(),
                EntryError::Spec => "ValueError",
            };
            Err(model_error(
                "Malformed manifest model entry",
                "error",
                Value::from(name),
            ))
        }
    }
}

// --------------------------------------------------------------------------------------
// Embedding spaces

pub const LEGACY_SPACE_PREFIX: &str = "legacy:";

/// A vector space: vectors are comparable only within the same space id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EmbeddingSpace {
    pub id: String,
    pub model_id: String,
    pub revision: String,
    pub dims: i64,
    pub modalities: BTreeSet<Modality>,
}

impl EmbeddingSpace {
    pub fn new(
        id: impl Into<String>,
        model_id: impl Into<String>,
        revision: impl Into<String>,
        dims: i64,
        modalities: BTreeSet<Modality>,
    ) -> Result<Self, DomainError> {
        if dims <= 0 {
            return Err(DomainError::invalid_embedding_space(
                "dims must be positive",
                crate::details! {"dims" => dims},
            ));
        }
        Ok(Self {
            id: id.into(),
            model_id: model_id.into(),
            revision: revision.into(),
            dims,
            modalities,
        })
    }

    /// A text-only space.
    pub fn text(
        id: impl Into<String>,
        model_id: impl Into<String>,
        revision: impl Into<String>,
        dims: i64,
    ) -> Result<Self, DomainError> {
        Self::new(id, model_id, revision, dims, BTreeSet::from([Modality::Text]))
    }

    pub fn is_legacy(&self) -> bool {
        self.id.starts_with(LEGACY_SPACE_PREFIX)
    }

    pub fn supports(&self, modality: Modality) -> bool {
        self.modalities.contains(&modality)
    }
}

pub fn space_id_for(model_id: &str, revision: &str, dims: i64) -> String {
    format!("{model_id}@{revision}/{dims}")
}

/// Space id for vectors written before Stage 24 (`asset_embeddings.provider`).
pub fn legacy_space_id(provider: &str, dims: i64) -> String {
    let provider = if provider.is_empty() { "unknown" } else { provider };
    format!("{LEGACY_SPACE_PREFIX}{provider}/{dims}")
}

/// Split `<model_id>@<revision>/<dims>` (or `legacy:<provider>/<dims>`).
pub fn parse_space_id(space_id: &str) -> Result<(String, String, i64), DomainError> {
    let malformed =
        || DomainError::invalid_embedding_space("Malformed space id", crate::details! {"space_id" => space_id});
    let (head, dims_text) = space_id.rsplit_once('/').ok_or_else(malformed)?;
    if dims_text.is_empty() || !dims_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(malformed());
    }
    let dims: i64 = dims_text.parse().map_err(|_| malformed())?;
    if dims <= 0 {
        return Err(malformed());
    }
    if let Some(provider) = head.strip_prefix(LEGACY_SPACE_PREFIX) {
        if provider.is_empty() {
            return Err(malformed());
        }
        return Ok((provider.to_string(), String::new(), dims));
    }
    let (model_id, revision) = head.split_once('@').ok_or_else(malformed)?;
    if !ID_RE.is_match(model_id) || !REVISION_RE.is_match(revision) {
        return Err(malformed());
    }
    Ok((model_id.to_string(), revision.to_string(), dims))
}

str_enum! {
    pub enum PeerVectorDecision {
        Index = "index",
        StoreOnly = "store_only",
    }
}

/// Synced `asset_index.embedding` vectors are indexed only in the same space.
///
/// Peers that send no `space` (pre-Stage-24) are an unknown space: stored, never indexed.
pub fn peer_vector_decision(
    active_space_id: Option<&str>,
    peer_space_id: Option<&str>,
    peer_dims: i64,
) -> PeerVectorDecision {
    let (Some(active), Some(peer)) = (active_space_id, peer_space_id) else {
        return PeerVectorDecision::StoreOnly;
    };
    if peer.is_empty() || peer != active {
        return PeerVectorDecision::StoreOnly;
    }
    match parse_space_id(peer) {
        Ok((_, _, dims)) if dims == peer_dims => PeerVectorDecision::Index,
        _ => PeerVectorDecision::StoreOnly,
    }
}

// --------------------------------------------------------------------------------------
// Matryoshka truncation

/// The correctly rounded sum of floats (Shewchuk's algorithm, `math.fsum` semantics).
pub fn fsum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for mut x in values {
        let mut kept = 0;
        for index in 0..partials.len() {
            let mut y = partials[index];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let hi = x + y;
            let lo = y - (hi - x);
            if lo != 0.0 {
                partials[kept] = lo;
                kept += 1;
            }
            x = hi;
        }
        partials.truncate(kept);
        partials.push(x);
    }
    let mut n = partials.len();
    if n == 0 {
        return 0.0;
    }
    n -= 1;
    let mut hi = partials[n];
    let mut lo = 0.0;
    while n > 0 {
        let x = hi;
        let y = partials[n - 1];
        n -= 1;
        hi = x + y;
        let yr = hi - x;
        lo = y - yr;
        if lo != 0.0 {
            break;
        }
    }
    if n > 0 && ((lo < 0.0 && partials[n - 1] < 0.0) || (lo > 0.0 && partials[n - 1] > 0.0)) {
        let y = lo * 2.0;
        let x = hi + y;
        let yr = x - hi;
        if y == yr {
            hi = x;
        }
    }
    hi
}

/// Keep the first `dims` components and L2-normalise them (Matryoshka truncation).
pub fn truncate_and_renormalize(vector: &[f64], dims: i64) -> Result<Vector, DomainError> {
    if dims <= 0 {
        return Err(DomainError::invalid_embedding_space(
            "dims must be positive",
            crate::details! {"dims" => dims},
        ));
    }
    if dims as usize > vector.len() {
        return Err(DomainError::invalid_embedding_space(
            "dims exceeds the vector length",
            crate::details! {"dims" => dims, "length" => vector.len()},
        ));
    }
    let head = &vector[..dims as usize];
    if head.iter().any(|value| !value.is_finite()) {
        return Err(DomainError::invalid_embedding_space(
            "Vector has non-finite values",
            Map::new(),
        ));
    }
    let norm = fsum(head.iter().map(|value| value * value)).sqrt();
    if norm == 0.0 {
        return Err(DomainError::invalid_embedding_space(
            "Cannot normalise a zero vector",
            Map::new(),
        ));
    }
    Ok(head.iter().map(|value| value / norm).collect())
}

/// An asset's vector score is the best score among its chunks.
pub fn best_chunk_scores(hits: impl IntoIterator<Item = (String, f64)>) -> HashMap<String, f64> {
    let mut best: HashMap<String, f64> = HashMap::new();
    for (asset_id, score) in hits {
        match best.get_mut(&asset_id) {
            Some(current) if score > *current => *current = score,
            Some(_) => {}
            None => {
                best.insert(asset_id, score);
            }
        }
    }
    best
}

/// The lowest similarity a semantic hit may have: the space's floor, raised to `top_score - margin` when the model
/// carries a margin (hits far below the best one are noise even above the floor).
pub fn semantic_cutoff(top_score: f64, floor: f64, margin: Option<f64>) -> f64 {
    match margin {
        None => floor,
        Some(margin) => floor.max(top_score - margin),
    }
}

/// `(floor, margin)` for vector hits in `space_id`: the model's calibrated values when `spec` is that space's model
/// and revision, else `DEFAULT_MIN_SIMILARITY` and no margin.
pub fn similarity_rule(spec: Option<&ModelSpec>, space_id: &str) -> (f64, Option<f64>) {
    let Ok((model_id, revision, dims)) = parse_space_id(space_id) else {
        return (DEFAULT_MIN_SIMILARITY, None);
    };
    match spec {
        Some(spec) if spec.model_id == model_id && spec.revision == revision => {
            (spec.min_similarity_for(dims), spec.similarity_margin)
        }
        _ => (DEFAULT_MIN_SIMILARITY, None),
    }
}

/// A hit this far above the floor is full-strength vector evidence (EmbeddingGemma 2: relevant documents sit
/// 0.0-0.24 above its 0.60 floor, median 0.17).
pub const SEMANTIC_FULL_STRENGTH_SPAN: f64 = 0.20;

/// A kept hit's vector evidence in [0, 1]: 0 at the floor, 1 for the query's best hit when that one is at least
/// `SEMANTIC_FULL_STRENGTH_SPAN` above the floor.
///
/// Raw cosines of one model sit in a narrow band (about 0.6-0.85 for EmbeddingGemma 2), so fusing them as they are
/// lets any lexical hit outrank a strong semantic one; this spreads the band the way text scores are normalised by
/// the best text hit, without making a weak best hit (just above the floor) look strong.
pub fn semantic_strength(score: f64, top_score: f64, floor: f64) -> f64 {
    let span = (top_score - floor).max(SEMANTIC_FULL_STRENGTH_SPAN);
    ((score - floor) / span).max(0.0).min(1.0)
}

/// The semantic hits that count as matches (`semantic_cutoff`); the rest are dropped before fusion.
pub fn relevant_semantic_scores(
    scores: &HashMap<String, f64>,
    floor: f64,
    margin: Option<f64>,
) -> HashMap<String, f64> {
    let Some(top) = scores.values().copied().reduce(f64::max) else {
        return HashMap::new();
    };
    let cut = semantic_cutoff(top, floor, margin);
    scores
        .iter()
        .filter(|(_, score)| **score >= cut)
        .map(|(key, score)| (key.clone(), *score))
        .collect()
}

// --------------------------------------------------------------------------------------
// Chunker

pub const DEFAULT_CHUNK_TOKENS: usize = 512;
pub const MAX_CHUNKS_PER_ASSET: usize = 16;
pub const CHARS_PER_TOKEN: usize = 3;
pub const EMBEDDING_BATCH_SIZE: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextChunk {
    pub chunk_no: i64,
    pub text: String,
    pub page: Option<i64>,
    pub estimated_tokens: i64,
}

fn is_wide(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // kana
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF // CJK ideographs
            | 0xAC00..=0xD7AF // hangul
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FFFF
    )
}

fn is_symbol(c: char) -> bool {
    c as u32 > 0x2000 && is_symbol_category(c)
}

/// (whole tokens, plain chars) contributed by one character.
fn char_cost(c: char) -> (usize, usize) {
    if is_space_char(c) || (is_alpha_char(c) && !is_wide(c)) {
        return (0, 1);
    }
    if is_wide(c) || is_digit_char(c) {
        return (1, 0); // CJK chars and digits tokenize ~1:1 (Gemma and Qwen split digits)
    }
    if is_symbol(c) {
        return (3, 0); // emoji / pictographs: several byte-level tokens
    }
    (1, 0) // punctuation, currency, combining marks, ZWJ, variation selectors
}

#[derive(Debug, Clone, Copy, Default)]
struct Budget {
    plain: usize,
    whole: usize,
}

impl Budget {
    fn add(&mut self, text: &str) {
        for c in text.chars() {
            let (whole, plain) = char_cost(c);
            self.whole += whole;
            self.plain += plain;
        }
    }

    fn tokens_with(&self, text: &str) -> usize {
        let mut next = *self;
        next.add(text);
        next.whole + next.plain.div_ceil(CHARS_PER_TOKEN)
    }
}

/// Conservative token estimate: letters and spaces at 3 chars/token; digits, CJK and punctuation 1 token each;
/// emoji 3. Calibrated against llama-server `/tokenize` for EmbeddingGemma 2 and Qwen3 in the Stage 23 spike
/// (`research/embedding-models-2026.md`).
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        Budget::default().tokens_with(text)
    }
}

const SENTENCE_END: &[char] = &['.', '!', '?', '。', '！', '？'];

/// Splits `text` like `re.split(r"(?<=[.!?。！？])\s+|\n+", text)`: after sentence ends and at newlines.
fn split_sentences(text: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < chars.len() {
        let (offset, c) = chars[index];
        let after_sentence = index > 0 && SENTENCE_END.contains(&chars[index - 1].1) && is_space_char(c);
        let run_end = if after_sentence {
            let mut end = index;
            while end < chars.len() && is_space_char(chars[end].1) {
                end += 1;
            }
            Some(end)
        } else if c == '\n' {
            let mut end = index;
            while end < chars.len() && chars[end].1 == '\n' {
                end += 1;
            }
            Some(end)
        } else {
            None
        };
        match run_end {
            Some(end) => {
                pieces.push(&text[start..offset]);
                start = chars.get(end).map_or(text.len(), |(byte, _)| *byte);
                index = end;
            }
            None => index += 1,
        }
    }
    pieces.push(&text[start..]);
    pieces
}

/// Matches of `\S+\s*` in `piece`: each word with its trailing whitespace.
fn split_words(piece: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut iter = piece.char_indices().peekable();
    while let Some(&(start, c)) = iter.peek() {
        if is_space_char(c) {
            iter.next();
            continue;
        }
        let mut seen_space = false;
        let mut end = piece.len();
        while let Some(&(offset, c)) = iter.peek() {
            let space = is_space_char(c);
            if seen_space && !space {
                end = offset;
                break;
            }
            seen_space |= space;
            iter.next();
        }
        words.push(&piece[start..end]);
    }
    words
}

/// Yield sentence-ish units ≤ `max_tokens`; hard-split by words, then by characters (long tokens, CJK without
/// spaces). `emit` returns `Break` to stop early, so the chunk cap stops the work.
fn split_units(text: &str, max_tokens: usize, emit: &mut dyn FnMut(String) -> ControlFlow<()>) -> ControlFlow<()> {
    for raw in split_sentences(text) {
        let piece = strip_ws(raw);
        if piece.is_empty() {
            continue;
        }
        if estimate_tokens(piece) <= max_tokens {
            emit(piece.to_string())?;
            continue;
        }
        let mut current = String::new();
        let mut budget = Budget::default();
        for word in split_words(piece) {
            if budget.tokens_with(crate::search_terms::rstrip_ws(word)) <= max_tokens {
                current.push_str(word);
                budget.add(word);
                continue;
            }
            if !strip_ws(&current).is_empty() {
                emit(strip_ws(&current).to_string())?;
            }
            current.clear();
            budget = Budget::default();
            for c in word.chars() {
                let mut buf = [0u8; 4];
                let text = c.encode_utf8(&mut buf);
                if budget.tokens_with(text) > max_tokens {
                    if !strip_ws(&current).is_empty() {
                        emit(strip_ws(&current).to_string())?;
                    }
                    current.clear();
                    budget = Budget::default();
                }
                current.push(c);
                budget.add(text);
            }
        }
        if !strip_ws(&current).is_empty() {
            emit(strip_ws(&current).to_string())?;
        }
    }
    ControlFlow::Continue(())
}

/// Pack text into ≤ `max_tokens` windows, first pages first, capped at `max_chunks`.
///
/// Windows never span pages, so a chunk maps to one page. Empty input → no chunks. Errors for
/// a zero budget; here a zero budget gives no chunks.
pub fn chunk_pages<S: AsRef<str>>(pages: &[S], max_tokens: usize, max_chunks: usize) -> Vec<TextChunk> {
    if max_tokens == 0 || max_chunks == 0 {
        return Vec::new();
    }
    let mut chunks: Vec<TextChunk> = Vec::new();
    let single = pages.len() == 1;
    // Never look past what the chunk cap can hold (x2 slack for window-edge waste).
    let limit = max_chunks
        .saturating_mul(max_tokens)
        .saturating_mul(CHARS_PER_TOKEN * 2);
    for (page_index, page) in pages.iter().enumerate() {
        let page = page.as_ref();
        let head: String = page.chars().take(limit).collect();
        let normalized: String = head.nfc().collect();
        let page_no = if single { None } else { Some(page_index as i64 + 1) };
        let mut current: Vec<String> = Vec::new();
        let mut joined = Budget::default();
        let flush = |current: &mut Vec<String>, joined: &mut Budget, chunks: &mut Vec<TextChunk>| {
            if !current.is_empty() {
                let text = current.join(" ");
                chunks.push(TextChunk {
                    chunk_no: chunks.len() as i64,
                    estimated_tokens: estimate_tokens(&text) as i64,
                    text,
                    page: page_no,
                });
            }
            current.clear();
            *joined = Budget::default();
        };
        let outcome = split_units(&normalized, max_tokens, &mut |unit: String| {
            if !current.is_empty() {
                let separated = format!(" {unit}");
                if joined.tokens_with(&separated) > max_tokens {
                    flush(&mut current, &mut joined, &mut chunks);
                    if chunks.len() >= max_chunks {
                        return ControlFlow::Break(());
                    }
                }
            }
            if !current.is_empty() {
                joined.add(" ");
            }
            joined.add(&unit);
            current.push(unit);
            ControlFlow::Continue(())
        });
        if outcome.is_break() {
            return chunks;
        }
        flush(&mut current, &mut joined, &mut chunks);
        if chunks.len() >= max_chunks {
            chunks.truncate(max_chunks);
            return chunks;
        }
    }
    chunks
}

pub fn chunk_text(text: &str, max_tokens: usize, max_chunks: usize) -> Vec<TextChunk> {
    chunk_pages(&[text], max_tokens, max_chunks)
}

pub fn batched<T: Clone>(items: &[T], size: usize) -> Result<Vec<Vec<T>>, InvalidArgumentError> {
    if size == 0 {
        return Err(InvalidArgumentError("size must be positive"));
    }
    Ok(items.chunks(size).map(<[T]>::to_vec).collect())
}

// --------------------------------------------------------------------------------------
// Activation state machine

str_enum! {
    pub enum SmartSearchState {
        Off = "off",
        Downloading = "downloading",
        Paused = "paused",
        Verifying = "verifying",
        Starting = "starting",
        Indexing = "indexing",
        Ready = "ready",
        Error = "error",
    }
}

str_enum! {
    pub enum SmartSearchErrorCode {
        Download = "download",
        Checksum = "checksum",
        Space = "space",
        Runtime = "runtime",
    }
}

str_enum! {
    pub enum SmartSearchEventKind {
        Activate = "activate",
        Pause = "pause",
        Resume = "resume",
        NetworkLost = "network_lost",
        NetworkRestored = "network_restored",
        Downloaded = "downloaded",
        Verified = "verified",
        RuntimeReady = "runtime_ready",
        Indexed = "indexed",
        Backlog = "backlog",
        Fail = "fail",
        Retry = "retry",
        Cancel = "cancel",
        Remove = "remove",
    }
}

pub const BACKLOG_REINDEX_THRESHOLD: i64 = 50;

/// Error codes each step may fail with. `ready` can only lose its runtime.
fn failable(state: SmartSearchState) -> Option<&'static [SmartSearchErrorCode]> {
    use SmartSearchErrorCode as Code;
    match state {
        SmartSearchState::Downloading => Some(&[Code::Download, Code::Space]),
        SmartSearchState::Verifying => Some(&[Code::Checksum]),
        SmartSearchState::Starting | SmartSearchState::Indexing | SmartSearchState::Ready => Some(&[Code::Runtime]),
        _ => None,
    }
}

const CANCELLABLE: &[SmartSearchState] = &[
    SmartSearchState::Downloading,
    SmartSearchState::Paused,
    SmartSearchState::Verifying,
    SmartSearchState::Starting,
    SmartSearchState::Error,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartSearchEvent {
    pub kind: SmartSearchEventKind,
    pub error_code: Option<SmartSearchErrorCode>,
    pub backlog: i64,
    pub bytes_total: i64,
    pub space_id: Option<String>,
}

impl SmartSearchEvent {
    pub fn new(kind: SmartSearchEventKind) -> Self {
        Self {
            kind,
            error_code: None,
            backlog: 0,
            bytes_total: 0,
            space_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartSearchStatus {
    pub state: SmartSearchState,
    pub space_id: Option<String>,
    pub bytes_done: i64,
    pub bytes_total: i64,
    pub waiting_network: bool,
    pub indexed_done: i64,
    pub indexed_total: i64,
    pub error_code: Option<SmartSearchErrorCode>,
    pub failed_step: Option<SmartSearchState>,
    /// Set when `ready` lost its runtime: after the restart it returns to `ready`, not `indexing`.
    pub was_ready: bool,
}

impl Default for SmartSearchStatus {
    fn default() -> Self {
        Self {
            state: SmartSearchState::Off,
            space_id: None,
            bytes_done: 0,
            bytes_total: 0,
            waiting_network: false,
            indexed_done: 0,
            indexed_total: 0,
            error_code: None,
            failed_step: None,
            was_ready: false,
        }
    }
}

impl SmartSearchStatus {
    pub fn validate(&self) -> Result<(), DomainError> {
        if (self.state == SmartSearchState::Error) != self.error_code.is_some() {
            return Err(DomainError::smart_search(
                INVALID_STATUS,
                "error_code is set exactly when state is error",
            ));
        }
        if self.waiting_network && self.state != SmartSearchState::Downloading {
            return Err(DomainError::smart_search(
                INVALID_STATUS,
                "waiting_network is a sub-state of downloading",
            ));
        }
        if self.bytes_done < 0 || self.indexed_done < 0 {
            return Err(DomainError::smart_search(
                INVALID_STATUS,
                "progress counters cannot be negative",
            ));
        }
        Ok(())
    }

    /// `self` after the construction-time invariant checks.
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    /// Vector search serves queries only once the space is ready (or re-indexing it).
    pub fn search_available(&self) -> bool {
        matches!(self.state, SmartSearchState::Ready | SmartSearchState::Indexing)
    }

    /// Fold into the pre-Stage-24 `embeddings_state` field for old clients.
    pub fn legacy_embeddings_state(&self) -> IndexProviderState {
        match self.state {
            SmartSearchState::Off => IndexProviderState::Disabled,
            SmartSearchState::Ready => IndexProviderState::Ready,
            SmartSearchState::Error => IndexProviderState::Failed,
            _ => IndexProviderState::Pending,
        }
    }
}

/// The single source of truth for legal smart search transitions.
///
/// Returns `illegal_smart_search_transition` for anything not listed in the contract.
pub fn transition(status: &SmartSearchStatus, event: SmartSearchEvent) -> Result<SmartSearchStatus, DomainError> {
    use SmartSearchEventKind as Kind;
    use SmartSearchState as State;
    let (state, kind) = (status.state, event.kind);
    let illegal = || DomainError::illegal_smart_search_transition(state, kind);
    let next = match kind {
        Kind::Activate => {
            if state != State::Off {
                return Err(illegal());
            }
            SmartSearchStatus {
                state: State::Downloading,
                space_id: event.space_id,
                bytes_total: event.bytes_total,
                ..SmartSearchStatus::default()
            }
        }
        Kind::Pause => {
            if state != State::Downloading {
                return Err(illegal());
            }
            SmartSearchStatus {
                state: State::Paused,
                waiting_network: false,
                ..status.clone()
            }
        }
        Kind::Resume => {
            if state != State::Paused {
                return Err(illegal());
            }
            SmartSearchStatus {
                state: State::Downloading,
                ..status.clone()
            }
        }
        Kind::NetworkLost | Kind::NetworkRestored => {
            if state != State::Downloading {
                return Err(illegal());
            }
            SmartSearchStatus {
                waiting_network: kind == Kind::NetworkLost,
                ..status.clone()
            }
        }
        Kind::Downloaded => {
            if state != State::Downloading {
                return Err(illegal());
            }
            SmartSearchStatus {
                state: State::Verifying,
                waiting_network: false,
                bytes_done: status.bytes_total,
                ..status.clone()
            }
        }
        Kind::Verified => {
            if state != State::Verifying {
                return Err(illegal());
            }
            SmartSearchStatus {
                state: State::Starting,
                ..status.clone()
            }
        }
        Kind::RuntimeReady => {
            if state != State::Starting {
                return Err(illegal());
            }
            let target = if status.was_ready {
                State::Ready
            } else {
                State::Indexing
            };
            SmartSearchStatus {
                state: target,
                was_ready: false,
                ..status.clone()
            }
        }
        Kind::Indexed => {
            if state != State::Indexing {
                return Err(illegal());
            }
            SmartSearchStatus {
                state: State::Ready,
                indexed_done: status.indexed_total,
                ..status.clone()
            }
        }
        Kind::Backlog => {
            if state != State::Ready {
                return Err(illegal());
            }
            if event.backlog <= BACKLOG_REINDEX_THRESHOLD {
                return Ok(status.clone());
            }
            SmartSearchStatus {
                state: State::Indexing,
                indexed_done: 0,
                indexed_total: event.backlog,
                ..status.clone()
            }
        }
        Kind::Fail => {
            let allowed = failable(state).ok_or_else(illegal)?;
            let Some(code) = event.error_code.filter(|code| allowed.contains(code)) else {
                return Err(illegal());
            };
            let failed_step = if state == State::Ready { State::Starting } else { state };
            SmartSearchStatus {
                state: State::Error,
                error_code: Some(code),
                failed_step: Some(failed_step),
                waiting_network: false,
                was_ready: state == State::Ready,
                ..status.clone()
            }
        }
        Kind::Retry => {
            let (true, Some(failed_step)) = (state == State::Error, status.failed_step) else {
                return Err(illegal());
            };
            if status.error_code == Some(SmartSearchErrorCode::Checksum) {
                // The bad file was deleted: download again from zero.
                SmartSearchStatus {
                    state: State::Downloading,
                    error_code: None,
                    failed_step: None,
                    bytes_done: 0,
                    ..status.clone()
                }
            } else {
                SmartSearchStatus {
                    state: failed_step,
                    error_code: None,
                    failed_step: None,
                    ..status.clone()
                }
            }
        }
        Kind::Cancel => {
            if !CANCELLABLE.contains(&state) {
                return Err(illegal());
            }
            SmartSearchStatus::default()
        }
        Kind::Remove => {
            if state == State::Off {
                return Err(illegal());
            }
            SmartSearchStatus::default()
        }
    };
    next.checked()
}

pub fn with_download_progress(status: &SmartSearchStatus, bytes_done: i64) -> Result<SmartSearchStatus, DomainError> {
    if !matches!(status.state, SmartSearchState::Downloading | SmartSearchState::Paused) {
        return Err(DomainError::smart_search(
            INVALID_PROGRESS,
            "Download progress outside the download step",
        ));
    }
    let ceiling = if status.bytes_total != 0 {
        status.bytes_total
    } else {
        bytes_done
    };
    SmartSearchStatus {
        bytes_done: bytes_done.min(ceiling).max(0),
        ..status.clone()
    }
    .checked()
}

pub fn with_index_progress(
    status: &SmartSearchStatus,
    done: i64,
    total: i64,
) -> Result<SmartSearchStatus, DomainError> {
    if status.state != SmartSearchState::Indexing {
        return Err(DomainError::smart_search(
            INVALID_PROGRESS,
            "Index progress outside the indexing step",
        ));
    }
    let total = total.max(0);
    SmartSearchStatus {
        indexed_done: done.min(total).max(0),
        indexed_total: total,
        ..status.clone()
    }
    .checked()
}

// --------------------------------------------------------------------------------------
// Settings migration and onboarding (contracts for Stage 24/25)

pub const EMBEDDINGS_PROVIDER_CHOICES: &[&str] = &["disabled", "managed", "custom", "mock"];
pub const ONBOARDING_MIN_CORES: i64 = 4;
pub const ONBOARDING_MIN_RAM_BYTES: i64 = 8 * 1024 * 1024 * 1024;

/// `0009_smart_search` rewrite: `jina` → `custom` when its model file exists, else `disabled`.
pub fn migrate_embeddings_provider(provider: &str, custom_model_exists: bool) -> String {
    if provider == "jina" {
        return if custom_model_exists { "custom" } else { "disabled" }.to_string();
    }
    if EMBEDDINGS_PROVIDER_CHOICES.contains(&provider) {
        return provider.to_string();
    }
    "disabled".to_string()
}

/// Whether a running process should follow the persisted smart search status instead of the provider it started
/// with: activation (`disabled` → `managed`) and removal (`managed` → `disabled`) then take effect with no restart.
/// Not when the environment pins `disabled`, when `managed` is not offered on the platform, or for
/// `custom`/`mock`, which keep their own wiring.
pub fn follows_smart_search_status<S: AsRef<str>>(configured_provider: &str, locked: bool, offered: &[S]) -> bool {
    if !offered.iter().any(|choice| choice.as_ref() == "managed") {
        return false;
    }
    configured_provider == "managed" || (configured_provider == "disabled" && !locked)
}

/// Android (§Android in `docs/design/smart-search.md`): the phone embeds only search queries, in process. Its
/// documents' vectors come from a desktop through sync, so it never queues document embeddings, and it keeps the
/// synced vectors when the feature is removed (it could not rebuild them).
pub fn embeds_documents(platform: &str) -> bool {
    !crate::settings_registry::is_phone(platform)
}

/// Physical RAM a phone needs for the query model: "6 GB" phones report about 5.5 GiB.
pub const ANDROID_MIN_RAM_BYTES: i64 = 5 * 1024 * 1024 * 1024;

/// Whether this device can run search by meaning. Desktops always can (the server is a separate process); a phone
/// needs the in-process model (`in_process`: linked, and a CPU it was built for) and enough RAM.
pub fn device_supports_smart_search(platform: &str, in_process: bool, ram_bytes: i64) -> bool {
    embeds_documents(platform) || (in_process && ram_bytes >= ANDROID_MIN_RAM_BYTES)
}

/// D8: onboarding offers smart search on capable machines; it is never enabled without the person's explicit
/// consent (the activation sheet).
pub fn suggest_in_onboarding(cpu_cores: i64, ram_bytes: i64) -> bool {
    cpu_cores >= ONBOARDING_MIN_CORES && ram_bytes >= ONBOARDING_MIN_RAM_BYTES
}

pub fn default_embedding_threads(cpu_cores: i64) -> i64 {
    (cpu_cores / 2).max(1).min(4)
}

str_enum! {
    /// `embedding_spaces.state`; at most one space is active.
    pub enum EmbeddingSpaceState {
        Building = "building",
        Active = "active",
        Retired = "retired",
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    /// The packaged model manifest (`bento-infrastructure/src/models/manifest.json`), as tests expect it.
    pub(crate) const MANIFEST_V1: &str = r#"{
  "schema_version": 1,
  "default_model_id": "embeddinggemma-2-q8_0",
  "models": [
    {
      "model_id": "embeddinggemma-2-q8_0",
      "revision": "6ea3e3a309d12a4779cfda98b8c19800d2d5da71",
      "display_name": "EmbeddingGemma 2",
      "license_spdx": "Apache-2.0",
      "source_url": "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/tree/6ea3e3a309d12a4779cfda98b8c19800d2d5da71",
      "files": [
        {
          "name": "embeddinggemma-2-Q8_0.gguf",
          "role": "weights",
          "urls": [
            "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/embeddinggemma-2-Q8_0.gguf"
          ],
          "size_bytes": 309855456,
          "sha256": "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135"
        },
        {
          "name": "mmproj-embeddinggemma-2-Q8_0.gguf",
          "role": "mmproj",
          "urls": [
            "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/mmproj-embeddinggemma-2-Q8_0.gguf"
          ],
          "size_bytes": 554821056,
          "sha256": "0531309472a6bc6f4b146c3736eee7795ec9db1903c25490d3c937490cef6dd8"
        }
      ],
      "native_dims": 768,
      "matryoshka_dims": [768, 512, 256, 128],
      "default_dims": 768,
      "min_similarity": {"768": 0.66, "512": 0.66, "256": 0.66, "128": 0.72},
      "similarity_margin": 0.08,
      "pooling": "mean",
      "context_tokens": 2048,
      "ubatch_tokens": 2048,
      "chunk_tokens": 512,
      "query_template": "task: search result | query: {q}",
      "document_template": "title: {title} | text: {text}",
      "modalities": ["text", "image"]
    },
    {
      "model_id": "qwen3-embedding-0.6b-q8_0",
      "revision": "370f27d7550e0def9b39c1f16d3fbaa13aa67728",
      "display_name": "Qwen3-Embedding-0.6B",
      "license_spdx": "Apache-2.0",
      "source_url": "https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/tree/370f27d7550e0def9b39c1f16d3fbaa13aa67728",
      "files": [
        {
          "name": "Qwen3-Embedding-0.6B-Q8_0.gguf",
          "role": "weights",
          "urls": [
            "https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/resolve/370f27d7550e0def9b39c1f16d3fbaa13aa67728/Qwen3-Embedding-0.6B-Q8_0.gguf"
          ],
          "size_bytes": 639150592,
          "sha256": "06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439"
        }
      ],
      "native_dims": 1024,
      "matryoshka_dims": [1024, 768, 512, 256],
      "default_dims": 1024,
      "pooling": "last",
      "context_tokens": 2048,
      "ubatch_tokens": 2048,
      "chunk_tokens": 512,
      "query_template": "Instruct: Given a search query, retrieve relevant files\nQuery:{q}",
      "document_template": "{text}",
      "modalities": ["text"]
    }
  ]
}"#;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::SmartSearchErrorCode as Code;
    use super::SmartSearchEventKind as Kind;
    use super::SmartSearchState as State;
    use super::tests_support::MANIFEST_V1;
    use super::*;

    const SPACE: &str = "embeddinggemma-2-q8_0@6ea3e3a309d12a4779cfda98b8c19800d2d5da71/512";
    const EG2_SHA: &str = "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135";

    fn manifest() -> Value {
        serde_json::from_str(MANIFEST_V1).unwrap()
    }

    fn parse(data: &Value) -> Result<(Vec<ModelSpec>, String), DomainError> {
        parse_manifest(data.as_object().unwrap())
    }

    fn specs() -> (ModelSpec, ModelSpec) {
        let (specs, _) = parse(&manifest()).unwrap();
        (specs[0].clone(), specs[1].clone())
    }

    // Model spec -----------------------------------------------------------------------

    #[test]
    fn packaged_manifest_matches_the_canonical_fixture() {
        let packaged: Value =
            serde_json::from_str(include_str!("../../bento-infrastructure/src/models/manifest.json")).unwrap();
        assert_eq!(packaged, manifest());
    }

    #[test]
    fn manifest_parses_default_and_fallback() {
        let (specs, default_id) = parse(&manifest()).unwrap();
        assert_eq!(default_id, "embeddinggemma-2-q8_0");
        let (eg2, qwen) = (&specs[0], &specs[1]);
        assert_eq!(eg2.weights().sha256, EG2_SHA);
        assert_eq!(eg2.text_bytes(), 309_855_456);
        assert_eq!(eg2.default_dims, 768);
        assert_eq!(
            eg2.space(None, false).unwrap().id,
            "embeddinggemma-2-q8_0@6ea3e3a309d12a4779cfda98b8c19800d2d5da71/768"
        );
        assert_eq!(eg2.space(Some(512), false).unwrap().dims, 512);
        assert_ne!(
            eg2.space(Some(512), false).unwrap().id,
            eg2.space(None, false).unwrap().id
        );
        assert_eq!(qwen.space(None, false).unwrap().dims, 1024);
        assert!(eg2.weights().urls[0].starts_with("https://huggingface.co/"));
        assert!(eg2.weights().urls[0].contains(&format!("/resolve/{}", eg2.revision)));
    }

    #[test]
    fn prefixes_are_asymmetric() {
        let (eg2, qwen) = specs();
        assert_eq!(
            eg2.format_query("  facturas de luz "),
            "task: search result | query: facturas de luz"
        );
        assert_eq!(
            eg2.format_document("Total 42 €", Some("factura.pdf")),
            "title: factura.pdf | text: Total 42 €"
        );
        assert_eq!(eg2.format_document("Total", None), "title: none | text: Total");
        assert_eq!(
            qwen.format_query("recibo"),
            "Instruct: Given a search query, retrieve relevant files\nQuery:recibo"
        );
        assert_eq!(qwen.format_document("recibo", Some("x.pdf")), "recibo");
    }

    #[test]
    fn invalid_dims_and_image_space_rejected() {
        let (eg2, qwen) = specs();
        assert_eq!(eg2.space(Some(300), false).unwrap_err().code, INVALID_MODEL_SPEC);
        // Only a model with an `mmproj` file embeds images.
        assert_eq!(qwen.space(None, true).unwrap_err().code, UNSUPPORTED_MODALITY);
    }

    fn mutated(path: &[Value], value: Value) -> Value {
        let mut data = manifest();
        let mut target = &mut data;
        for key in &path[..path.len() - 1] {
            target = match key {
                Value::String(key) => &mut target[key.as_str()],
                Value::Number(index) => &mut target[index.as_u64().unwrap() as usize],
                _ => unreachable!(),
            };
        }
        match &path[path.len() - 1] {
            Value::String(key) => target[key.as_str()] = value,
            Value::Number(index) => target[index.as_u64().unwrap() as usize] = value,
            _ => unreachable!(),
        }
        data
    }

    #[test]
    fn manifest_validation_rejects() {
        let cases: Vec<(Value, Value)> = vec![
            (json!(["schema_version"]), json!(2)),
            (json!(["default_model_id"]), json!("nope")),
            (json!(["models"]), json!([])),
            (json!(["models", 0, "files", 0, "sha256"]), json!("ABC")),
            (
                json!(["models", 0, "files", 0, "urls"]),
                json!(["http://huggingface.co/x"]),
            ),
            (json!(["models", 0, "files", 0, "urls"]), json!([])),
            (json!(["models", 0, "files", 0, "name"]), json!("../evil.gguf")),
            (json!(["models", 0, "files", 0, "size_bytes"]), json!(0)),
            (json!(["models", 0, "files", 0, "role"]), json!("mmproj")),
            (json!(["models", 0, "default_dims"]), json!(300)),
            (json!(["models", 0, "matryoshka_dims"]), json!([512, 256])),
            (json!(["models", 0, "query_template"]), json!("query: ")),
            (json!(["models", 0, "document_template"]), json!("title: {title}")),
            (json!(["models", 0, "revision"]), json!("main")),
            (json!(["models", 0, "model_id"]), json!("Bad Id")),
            (json!(["models", 0, "pooling"]), json!("max")),
            (json!(["models", 0, "chunk_tokens"]), json!(4096)),
            (json!(["models", 0, "modalities"]), json!(["image"])),
            (json!(["models", 0, "min_similarity"]), json!({"999": 0.5})),
            (json!(["models", 0, "min_similarity"]), json!({"768": 1.2})),
            (json!(["models", 0, "min_similarity"]), json!({"768": -0.1})),
            (json!(["models", 0, "min_similarity"]), json!(["768", 0.5])),
            (json!(["models", 0, "similarity_margin"]), json!(0.0)),
            (json!(["models", 0, "similarity_margin"]), json!(1.5)),
        ];
        for (path, value) in cases {
            let data = mutated(path.as_array().unwrap(), value.clone());
            assert_eq!(parse(&data).unwrap_err().code, INVALID_MODEL_SPEC, "{path} = {value}");
        }
        let mut duplicate = mutated(
            &[json!("models"), json!(1), json!("model_id")],
            json!("embeddinggemma-2-q8_0"),
        );
        duplicate["models"][1]["revision"] = duplicate["models"][0]["revision"].clone();
        assert_eq!(parse(&duplicate).unwrap_err().code, INVALID_MODEL_SPEC);
    }

    #[test]
    fn missing_key_is_a_spec_error() {
        let mut data = manifest();
        data["models"][0].as_object_mut().unwrap().remove("pooling");
        let error = parse(&data).unwrap_err();
        assert_eq!(error.code, INVALID_MODEL_SPEC);
        assert_eq!(error.details.get("error"), Some(&json!("KeyError")));
    }

    #[test]
    fn model_file_role_enum() {
        let file = ModelFile::new(
            "m.gguf",
            ModelFileRole::Mmproj,
            vec!["https://h/m.gguf".into()],
            1,
            "0".repeat(64),
        )
        .unwrap();
        assert_eq!(file.role, ModelFileRole::Mmproj);
    }

    // Similarity floor -----------------------------------------------------------------

    #[test]
    fn the_default_model_carries_its_calibrated_floor_per_dims() {
        let (eg2, qwen) = specs();
        assert_eq!(eg2.min_similarity_for(768), 0.66);
        assert_eq!(eg2.min_similarity_for(512), 0.66);
        assert_eq!(eg2.min_similarity_for(128), 0.72);
        assert_eq!(eg2.similarity_margin, Some(0.08));
        assert_eq!(qwen.min_similarity_for(1024), DEFAULT_MIN_SIMILARITY);
        assert_eq!(qwen.similarity_margin, None);
    }

    #[test]
    fn the_rule_applies_to_the_spec_space_only() {
        let (eg2, _) = specs();
        let own = eg2.space(Some(512), false).unwrap().id;
        assert_eq!(similarity_rule(Some(&eg2), &own), (0.66, Some(0.08)));
        let other_revision = space_id_for(&eg2.model_id, &"b".repeat(40), 768);
        assert_eq!(
            similarity_rule(Some(&eg2), &other_revision),
            (DEFAULT_MIN_SIMILARITY, None)
        );
        assert_eq!(similarity_rule(None, &own), (DEFAULT_MIN_SIMILARITY, None));
        assert_eq!(
            similarity_rule(Some(&eg2), &legacy_space_id("mock", 768)),
            (DEFAULT_MIN_SIMILARITY, None)
        );
        assert_eq!(
            similarity_rule(Some(&eg2), "not a space"),
            (DEFAULT_MIN_SIMILARITY, None)
        );
    }

    fn scores(pairs: &[(&str, f64)]) -> HashMap<String, f64> {
        pairs.iter().map(|(key, value)| (key.to_string(), *value)).collect()
    }

    #[test]
    fn hits_below_the_floor_or_far_below_the_best_are_dropped() {
        let all = scores(&[("beach", 0.78), ("hotel", 0.66), ("noise", 0.62), ("below", 0.59)]);
        assert_eq!(
            relevant_semantic_scores(&all, 0.60, None),
            scores(&[("beach", 0.78), ("hotel", 0.66), ("noise", 0.62)])
        );
        assert_eq!(
            relevant_semantic_scores(&all, 0.60, Some(0.15)),
            scores(&[("beach", 0.78), ("hotel", 0.66)])
        );
        assert!(relevant_semantic_scores(&scores(&[("a", 0.55), ("b", 0.41)]), 0.60, Some(0.15)).is_empty());
        assert!(relevant_semantic_scores(&HashMap::new(), 0.60, None).is_empty());
    }

    #[test]
    fn cutoff_and_strength() {
        assert_eq!(semantic_cutoff(0.80, 0.60, None), 0.60);
        assert!((semantic_cutoff(0.80, 0.60, Some(0.15)) - 0.65).abs() < 1e-9);
        assert_eq!(semantic_cutoff(0.70, 0.60, Some(0.15)), 0.60);
        assert_eq!(semantic_strength(0.80, 0.80, 0.60), 1.0);
        assert!((semantic_strength(0.70, 0.80, 0.60) - 0.5).abs() < 1e-9);
        assert_eq!(semantic_strength(0.60, 0.80, 0.60), 0.0);
        assert_eq!(semantic_strength(0.90, 0.90, 0.60), 1.0);
        assert!((semantic_strength(0.75, 0.90, 0.60) - 0.5).abs() < 1e-9);
        assert!((semantic_strength(0.65, 0.65, 0.60) - 0.25).abs() < 1e-9);
        assert_eq!(semantic_strength(0.60, 0.60, 0.60), 0.0);
    }

    #[test]
    fn a_spec_can_be_built_with_its_own_values() {
        let (eg2, _) = specs();
        let spec = ModelSpec {
            min_similarity: vec![(256, 0.5)],
            similarity_margin: None,
            ..eg2
        };
        assert_eq!(spec.min_similarity_for(256), 0.5);
        assert_eq!(spec.min_similarity_for(768), DEFAULT_MIN_SIMILARITY);
    }

    // Embedding spaces -----------------------------------------------------------------

    #[test]
    fn space_ids_round_trip() {
        assert_eq!(
            parse_space_id("embeddinggemma-2-q8_0@6ea3e3a3/512").unwrap(),
            ("embeddinggemma-2-q8_0".into(), "6ea3e3a3".into(), 512)
        );
        assert_eq!(legacy_space_id("jina", 768), "legacy:jina/768");
        assert_eq!(
            parse_space_id("legacy:jina/768").unwrap(),
            ("jina".into(), String::new(), 768)
        );
        assert_eq!(legacy_space_id("", 3), "legacy:unknown/3");
        for bad in [
            "",
            "x",
            "m@abcdef1/0",
            "m@abcdef1/x",
            "m/512",
            "M@abcdef1/512",
            "m@main/512",
            "legacy:/5",
        ] {
            assert_eq!(parse_space_id(bad).unwrap_err().code, INVALID_EMBEDDING_SPACE, "{bad}");
        }
    }

    #[test]
    fn space_modalities_and_legacy_flag() {
        let (eg2, _) = specs();
        let space = eg2.space(None, false).unwrap();
        assert!(space.supports(Modality::Text) && !space.supports(Modality::Image));
        assert!(!space.is_legacy());
    }

    #[test]
    fn peer_vectors_index_only_in_the_same_space() {
        let active = "embeddinggemma-2-q8_0@6ea3e3a3/512";
        assert_eq!(
            peer_vector_decision(Some(active), Some(active), 512),
            PeerVectorDecision::Index
        );
        assert_eq!(
            peer_vector_decision(Some(active), Some(active), 768),
            PeerVectorDecision::StoreOnly
        );
        assert_eq!(
            peer_vector_decision(Some(active), Some("embeddinggemma-2-q8_0@6ea3e3a3/768"), 768),
            PeerVectorDecision::StoreOnly
        );
        assert_eq!(
            peer_vector_decision(Some(active), None, 512),
            PeerVectorDecision::StoreOnly
        );
        assert_eq!(
            peer_vector_decision(None, Some(active), 512),
            PeerVectorDecision::StoreOnly
        );
    }

    // Matryoshka -----------------------------------------------------------------------

    fn approx(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn truncate_and_renormalize_works() {
        let out = truncate_and_renormalize(&[3.0, 4.0, 12.0], 2).unwrap();
        assert!(approx(&out, &[0.6, 0.8]));
        assert!((fsum(out.iter().map(|v| v * v)) - 1.0).abs() < 1e-12);
        assert!(approx(
            &truncate_and_renormalize(&[1.0, 1.0, 1.0, 1.0], 4).unwrap(),
            &[0.5, 0.5, 0.5, 0.5]
        ));
        let a = truncate_and_renormalize(&[1.0, 0.0, 5.0], 2).unwrap();
        let b = truncate_and_renormalize(&[0.9, 0.1, -5.0], 2).unwrap();
        assert!(fsum(a.iter().zip(&b).map(|(x, y)| x * y)) > 0.99);
        for (vector, dims) in [
            (vec![1.0, 2.0], 3),
            (vec![1.0], 0),
            (vec![0.0, 0.0], 2),
            (vec![f64::NAN, 1.0], 2),
            (vec![f64::INFINITY, 1.0], 1),
        ] {
            assert_eq!(
                truncate_and_renormalize(&vector, dims).unwrap_err().code,
                INVALID_EMBEDDING_SPACE
            );
        }
        assert_eq!(fsum([0.1; 10]), 1.0);
        assert_eq!(fsum([1e100, 1.0, -1e100, 1e-100]), 1.0);
    }

    #[test]
    fn best_chunk_score_wins() {
        let best = best_chunk_scores(vec![
            ("a".into(), 0.2),
            ("b".into(), 0.5),
            ("a".into(), 0.7),
            ("a".into(), 0.1),
        ]);
        assert_eq!(best, scores(&[("a", 0.7), ("b", 0.5)]));
    }

    // Settings / onboarding ------------------------------------------------------------

    #[test]
    fn embeddings_provider_migration() {
        for (provider, exists, expected) in [
            ("jina", true, "custom"),
            ("jina", false, "disabled"),
            ("mock", false, "mock"),
            ("disabled", true, "disabled"),
            ("weird", true, "disabled"),
        ] {
            assert_eq!(migrate_embeddings_provider(provider, exists), expected);
        }
    }

    #[test]
    fn phones_embed_queries_only_and_need_enough_memory() {
        let gib = 1024_i64.pow(3);
        assert!(embeds_documents("auto"));
        assert!(!embeds_documents("android"));
        assert!(device_supports_smart_search("auto", false, 0));
        assert!(device_supports_smart_search("android", true, 6 * gib));
        assert!(!device_supports_smart_search("android", false, 12 * gib));
        assert!(!device_supports_smart_search("android", true, 4 * gib));
    }

    #[test]
    fn onboarding_suggestion_and_threads() {
        let gib = 1024_i64.pow(3);
        assert!(suggest_in_onboarding(4, 8 * gib));
        assert!(!suggest_in_onboarding(2, 16 * gib));
        assert!(!suggest_in_onboarding(8, 4 * gib));
        assert_eq!([1, 2, 4, 8, 16].map(default_embedding_threads), [1, 1, 2, 4, 4]);
    }

    #[test]
    fn who_follows_the_status() {
        let auto = crate::settings_registry::embeddings_provider_choices("auto");
        let android = crate::settings_registry::embeddings_provider_choices("android");
        for (provider, locked, offered, follows) in [
            ("disabled", false, auto, true),
            ("managed", false, auto, true),
            ("managed", true, auto, true),
            ("disabled", true, auto, false),
            ("custom", false, auto, false),
            ("mock", false, auto, false),
            ("disabled", false, android, true),
            ("managed", false, android, true),
            ("custom", false, android, false),
        ] {
            assert_eq!(
                follows_smart_search_status(provider, locked, offered),
                follows,
                "{provider} {locked}"
            );
        }
    }

    // Chunker ---------------------------------------------------------------------------

    fn texts(chunks: &[TextChunk]) -> Vec<String> {
        chunks.iter().map(|chunk| chunk.text.clone()).collect()
    }

    fn chunk(text: &str, max_tokens: usize) -> Vec<TextChunk> {
        chunk_text(text, max_tokens, MAX_CHUNKS_PER_ASSET)
    }

    #[test]
    fn empty_and_blank_inputs_give_no_chunks() {
        assert!(chunk("", DEFAULT_CHUNK_TOKENS).is_empty());
        assert!(chunk("  \n\t \n", DEFAULT_CHUNK_TOKENS).is_empty());
        assert!(chunk_pages::<&str>(&[], DEFAULT_CHUNK_TOKENS, MAX_CHUNKS_PER_ASSET).is_empty());
        assert!(chunk_pages(&["", "  "], DEFAULT_CHUNK_TOKENS, MAX_CHUNKS_PER_ASSET).is_empty());
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn token_estimate_golden() {
        for (text, tokens) in [
            ("Hola mundo", 4),
            ("hello", 2),
            ("42,10 €", 7),
            ("東京タワー", 5),
            ("👍", 3),
            ("👍🏽", 6),
            ("niño", 2),
            ("nin\u{0303}o", 3),
        ] {
            assert_eq!(estimate_tokens(text), tokens, "{text}");
        }
    }

    #[test]
    fn spanish_golden_split_on_sentences() {
        let text = "Factura de luz. Importe total: 42,10 €. Vence el 3 de marzo.\nGracias por su pago.";
        assert_eq!(
            texts(&chunk(text, 10)),
            vec![
                "Factura de luz.",
                "Importe total:",
                "42,10 €.",
                "Vence el 3 de marzo.",
                "Gracias por su pago."
            ]
        );
        assert_eq!(
            texts(&chunk(text, 512)),
            vec!["Factura de luz. Importe total: 42,10 €. Vence el 3 de marzo. Gracias por su pago."]
        );
    }

    #[test]
    fn english_golden_split_on_words_when_a_sentence_is_too_long() {
        let text = "one two three four five six seven eight nine ten eleven twelve";
        assert_eq!(
            texts(&chunk(text, 5)),
            vec![
                "one two three",
                "four five six",
                "seven eight",
                "nine ten eleven",
                "twelve"
            ]
        );
    }

    #[test]
    fn cjk_without_spaces_is_cut_by_characters() {
        let chunks = chunk("東京タワーは東京都港区にある電波塔です。高さは333メートルです。", 10);
        assert_eq!(
            texts(&chunks),
            vec![
                "東京タワーは東京都港",
                "区にある電波塔です。",
                "高さは333メートル",
                "です。"
            ]
        );
        assert!(chunks.iter().all(|c| c.estimated_tokens <= 10));
    }

    #[test]
    fn emoji_are_never_split_mid_sequence_into_overbudget_chunks() {
        let text = "Cumpleaños en la playa 🎂🏖️👨‍👩‍👧 ".repeat(8);
        let chunks = chunk(&text, 32);
        assert!(chunks.len() < 16 && chunks.iter().all(|c| c.estimated_tokens <= 32));
        assert_eq!(texts(&chunks).concat().replace(' ', ""), text.replace(' ', ""));
    }

    #[test]
    fn long_unbroken_token_is_hard_split() {
        let mut expected = vec!["a".repeat(24); 4];
        expected.push("a".repeat(4));
        assert_eq!(texts(&chunk(&"a".repeat(100), 8)), expected);
    }

    #[test]
    fn pages_keep_order_and_numbers_and_never_span_pages() {
        let chunks = chunk_pages(&["página uno corta", "", "page three"], 50, MAX_CHUNKS_PER_ASSET);
        let shape: Vec<(i64, Option<i64>, String)> =
            chunks.iter().map(|c| (c.chunk_no, c.page, c.text.clone())).collect();
        assert_eq!(
            shape,
            vec![
                (0, Some(1), "página uno corta".into()),
                (1, Some(3), "page three".into())
            ]
        );
        assert_eq!(chunk("solo", DEFAULT_CHUNK_TOKENS)[0].page, None);
    }

    #[test]
    fn cap_keeps_first_pages_first() {
        let pages: Vec<String> = (1..40)
            .map(|i| format!("página {i} {}", "palabra ".repeat(600)))
            .collect();
        let chunks = chunk_pages(&pages, DEFAULT_CHUNK_TOKENS, MAX_CHUNKS_PER_ASSET);
        assert_eq!(chunks.len(), MAX_CHUNKS_PER_ASSET);
        assert!(chunks[0].text.starts_with("página 1 "));
        assert_eq!(
            chunks.iter().map(|c| c.chunk_no).collect::<Vec<_>>(),
            (0..16).collect::<Vec<i64>>()
        );
        assert!(chunks.iter().all(|c| c.estimated_tokens <= 512));
    }

    #[test]
    fn huge_input_is_bounded() {
        assert_eq!(
            chunk(&"palabra ".repeat(2_000_000), DEFAULT_CHUNK_TOKENS).len(),
            MAX_CHUNKS_PER_ASSET
        );
    }

    #[test]
    fn invalid_budgets_and_batches() {
        assert!(chunk_text("x", 0, MAX_CHUNKS_PER_ASSET).is_empty());
        assert!(chunk_text("x", DEFAULT_CHUNK_TOKENS, 0).is_empty());
        let items: Vec<String> = (0..19).map(|i| i.to_string()).collect();
        let batches = batched(&items, EMBEDDING_BATCH_SIZE).unwrap();
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), vec![8, 8, 3]);
        assert!(batched::<String>(&[], EMBEDDING_BATCH_SIZE).unwrap().is_empty());
        assert_eq!(batched(&items, 0), Err(InvalidArgumentError("size must be positive")));
    }

    // State machine ---------------------------------------------------------------------

    fn status_in(state: State) -> SmartSearchStatus {
        if state == State::Error {
            return SmartSearchStatus {
                state,
                error_code: Some(Code::Download),
                failed_step: Some(State::Downloading),
                ..SmartSearchStatus::default()
            };
        }
        SmartSearchStatus {
            state,
            space_id: if state == State::Off { None } else { Some(SPACE.into()) },
            bytes_total: 100,
            ..SmartSearchStatus::default()
        }
    }

    fn legal(state: State, kind: Kind, code: Option<Code>) -> Option<State> {
        Some(match (state, kind, code) {
            (State::Off, Kind::Activate, None) => State::Downloading,
            (State::Downloading, Kind::Pause, None) => State::Paused,
            (State::Paused, Kind::Resume, None) => State::Downloading,
            (State::Downloading, Kind::NetworkLost | Kind::NetworkRestored, None) => State::Downloading,
            (State::Downloading, Kind::Downloaded, None) => State::Verifying,
            (State::Verifying, Kind::Verified, None) => State::Starting,
            (State::Starting, Kind::RuntimeReady, None) => State::Indexing,
            (State::Indexing, Kind::Indexed, None) => State::Ready,
            (State::Ready, Kind::Backlog, None) => State::Indexing,
            (State::Downloading, Kind::Fail, Some(Code::Download | Code::Space)) => State::Error,
            (State::Verifying, Kind::Fail, Some(Code::Checksum)) => State::Error,
            (State::Starting | State::Indexing | State::Ready, Kind::Fail, Some(Code::Runtime)) => State::Error,
            (State::Error, Kind::Retry, None) => State::Downloading,
            (
                State::Downloading | State::Paused | State::Verifying | State::Starting | State::Error,
                Kind::Cancel,
                None,
            ) => State::Off,
            (s, Kind::Remove, None) if s != State::Off => State::Off,
            _ => return None,
        })
    }

    fn event(kind: Kind, code: Option<Code>) -> SmartSearchEvent {
        SmartSearchEvent {
            kind,
            error_code: code,
            backlog: BACKLOG_REINDEX_THRESHOLD + 1,
            bytes_total: 100,
            space_id: Some(SPACE.into()),
        }
    }

    #[test]
    fn every_transition_is_either_in_the_table_or_raises() {
        for &state in State::ALL {
            for &kind in Kind::ALL {
                let codes: Vec<Option<Code>> = if kind == Kind::Fail {
                    std::iter::once(None)
                        .chain(Code::ALL.iter().copied().map(Some))
                        .collect()
                } else {
                    vec![None]
                };
                for code in codes {
                    let result = transition(&status_in(state), event(kind, code));
                    match legal(state, kind, code) {
                        Some(target) => assert_eq!(result.unwrap().state, target, "{state} {kind} {code:?}"),
                        None => assert_eq!(result.unwrap_err().code, ILLEGAL_SMART_SEARCH_TRANSITION),
                    }
                }
            }
        }
    }

    fn ev(kind: Kind) -> SmartSearchEvent {
        SmartSearchEvent::new(kind)
    }

    fn activate(bytes_total: i64, space_id: Option<&str>) -> SmartSearchEvent {
        SmartSearchEvent {
            bytes_total,
            space_id: space_id.map(str::to_string),
            ..ev(Kind::Activate)
        }
    }

    fn fail(code: Code) -> SmartSearchEvent {
        SmartSearchEvent {
            error_code: Some(code),
            ..ev(Kind::Fail)
        }
    }

    fn backlog(size: i64) -> SmartSearchEvent {
        SmartSearchEvent {
            backlog: size,
            ..ev(Kind::Backlog)
        }
    }

    #[test]
    fn happy_path_with_pause_and_network_drop() {
        let s = transition(&SmartSearchStatus::default(), activate(1000, Some(SPACE))).unwrap();
        let s = with_download_progress(&s, 400).unwrap();
        let s = transition(&s, ev(Kind::NetworkLost)).unwrap();
        assert!(s.waiting_network && s.state == State::Downloading);
        let s = transition(&s, ev(Kind::Pause)).unwrap();
        assert!(s.state == State::Paused && !s.waiting_network && s.bytes_done == 400);
        let s = transition(&s, ev(Kind::Resume)).unwrap();
        let s = transition(&s, ev(Kind::Downloaded)).unwrap();
        assert_eq!(s.bytes_done, 1000);
        let s = transition(&s, ev(Kind::Verified)).unwrap();
        let s = transition(&s, ev(Kind::RuntimeReady)).unwrap();
        let s = with_index_progress(&s, 5, 20).unwrap();
        assert_eq!((s.indexed_done, s.indexed_total), (5, 20));
        let s = transition(&s, ev(Kind::Indexed)).unwrap();
        assert!(s.state == State::Ready && s.indexed_done == 20 && s.space_id.as_deref() == Some(SPACE));
        assert!(s.search_available() && s.legacy_embeddings_state() == IndexProviderState::Ready);
    }

    #[test]
    fn download_error_retry_resumes_from_partial_file() {
        let s = transition(&SmartSearchStatus::default(), activate(1000, None)).unwrap();
        let s = with_download_progress(&s, 600).unwrap();
        let s = transition(&s, fail(Code::Download)).unwrap();
        assert_eq!(s.failed_step, Some(State::Downloading));
        assert_eq!(s.legacy_embeddings_state(), IndexProviderState::Failed);
        let s = transition(&s, ev(Kind::Retry)).unwrap();
        assert!(s.state == State::Downloading && s.bytes_done == 600 && s.error_code.is_none());
    }

    #[test]
    fn checksum_error_retry_restarts_from_zero() {
        let s = transition(&SmartSearchStatus::default(), activate(1000, None)).unwrap();
        let s = transition(&s, ev(Kind::Downloaded)).unwrap();
        let s = transition(&s, fail(Code::Checksum)).unwrap();
        let s = transition(&s, ev(Kind::Retry)).unwrap();
        assert!(s.state == State::Downloading && s.bytes_done == 0);
    }

    #[test]
    fn runtime_error_retry_returns_to_failed_step() {
        for failed in [State::Starting, State::Indexing] {
            let base = SmartSearchStatus {
                state: failed,
                space_id: Some(SPACE.into()),
                ..SmartSearchStatus::default()
            };
            let s = transition(&base, fail(Code::Runtime)).unwrap();
            assert_eq!(transition(&s, ev(Kind::Retry)).unwrap().state, failed);
        }
    }

    #[test]
    fn ready_losing_runtime_restarts_and_returns_to_ready() {
        let ready = SmartSearchStatus {
            state: State::Ready,
            space_id: Some(SPACE.into()),
            ..SmartSearchStatus::default()
        };
        let s = transition(&ready, fail(Code::Runtime)).unwrap();
        let s = transition(&s, ev(Kind::Retry)).unwrap();
        assert_eq!(s.state, State::Starting);
        assert_eq!(transition(&s, ev(Kind::RuntimeReady)).unwrap().state, State::Ready);
    }

    #[test]
    fn small_backlog_does_not_flicker_ready() {
        let ready = SmartSearchStatus {
            state: State::Ready,
            space_id: Some(SPACE.into()),
            ..SmartSearchStatus::default()
        };
        assert_eq!(transition(&ready, backlog(1)).unwrap(), ready);
        assert_eq!(transition(&ready, backlog(BACKLOG_REINDEX_THRESHOLD)).unwrap(), ready);
        let grown = transition(&ready, backlog(BACKLOG_REINDEX_THRESHOLD + 1)).unwrap();
        assert!(grown.state == State::Indexing && grown.indexed_total == BACKLOG_REINDEX_THRESHOLD + 1);
        assert!(grown.search_available());
    }

    #[test]
    fn cancel_and_remove_leave_a_clean_off_status() {
        let s = transition(&SmartSearchStatus::default(), activate(10, None)).unwrap();
        let s = with_download_progress(&s, 5).unwrap();
        assert_eq!(transition(&s, ev(Kind::Cancel)).unwrap(), SmartSearchStatus::default());
        let ready = SmartSearchStatus {
            state: State::Ready,
            space_id: Some(SPACE.into()),
            ..SmartSearchStatus::default()
        };
        assert_eq!(
            transition(&ready, ev(Kind::Remove)).unwrap(),
            SmartSearchStatus::default()
        );
    }

    #[test]
    fn status_invariants() {
        let with = |state: State| SmartSearchStatus {
            state,
            ..SmartSearchStatus::default()
        };
        assert!(with(State::Error).validate().is_err());
        assert!(
            SmartSearchStatus {
                error_code: Some(Code::Runtime),
                ..with(State::Ready)
            }
            .validate()
            .is_err()
        );
        assert!(
            SmartSearchStatus {
                waiting_network: true,
                ..with(State::Paused)
            }
            .validate()
            .is_err()
        );
        assert_eq!(
            with_download_progress(&with(State::Ready), 1).unwrap_err().code,
            INVALID_PROGRESS
        );
        assert_eq!(
            with_index_progress(&with(State::Ready), 1, 2).unwrap_err().code,
            INVALID_PROGRESS
        );
        assert_eq!(
            SmartSearchStatus::default().legacy_embeddings_state(),
            IndexProviderState::Disabled
        );
        assert_eq!(
            with(State::Verifying).legacy_embeddings_state(),
            IndexProviderState::Pending
        );
    }

    #[test]
    fn download_progress_is_clamped() {
        let s = transition(&SmartSearchStatus::default(), activate(10, None)).unwrap();
        assert_eq!(with_download_progress(&s, 99).unwrap().bytes_done, 10);
        assert_eq!(with_download_progress(&s, -3).unwrap().bytes_done, 0);
    }
}
