//! `GET /search` (hybrid text + smart search).

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::embeddings::{DisabledEmbeddingProvider, LlamaCppEmbeddingProvider, MockEmbeddingProvider};
use bento_adapters::repositories::photo_details::SQLitePhotoDetails;
use bento_adapters::search::composite::{
    CompositeSearchIndex, LegacyQueryEmbeddingProviderPort, QueryEmbeddingProvider, QueryEmbeddingProviderPort,
};
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_application::search::{SearchAssetsQuery, SearchUseCase};
use bento_domain::errors::DomainError;
use bento_domain::indexing::EmbeddingRecord;
use bento_domain::search::{SearchFacet, SearchHit, SearchOrigin, SearchResultType};
use bento_domain::smart_search::{EmbeddingSpace, ModelSpec, Vector};
use bento_domain::spaces::SpaceScope;
use bento_infrastructure::embedding_setup::{EmbeddingProvider, build_query_provider, default_model_ports};
use bento_infrastructure::mtproto::wiring::try_session_factory;
use bento_ports::providers::EmbeddingProviderPort;
use bento_ports::repositories::ClockPort;

use crate::main_module::AppState;
use crate::routes_common::{
    QueryParams, ValidationIssue, internal_server_error, isoformat_opt, ok_json, request_validation_response,
};
use crate::routes_content::error_response;
use crate::routes_smart_search::live_embedding_key;

/// `AppCache` key of injected dependencies (a test or an embedding host); never rebuilt when present.
pub const SEARCH_ROUTE_DEPENDENCIES_KEY: &str = "routes_search.dependencies";
/// `AppCache` key of the dependencies built for the live embedding configuration.
const SEARCH_ROUTE_CACHE_KEY: &str = "routes_search.cache";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchSnippetResponse {
    pub text: String,
    /// `[start, end)` offsets into `text`, in UTF-16 code units.
    pub highlights: Vec<(i64, i64)>,
    /// The match reason the excerpt comes from (`ocr_text`, `filename`, `folder_name`, `album`).
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchItemResponse {
    pub id: String,
    pub space_id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub asset_id: Option<String>,
    pub title: String,
    pub subtitle: Option<String>,
    pub thumbnail_url: Option<String>,
    pub score: f64,
    /// Spanish sentence for the web UI; clients that localize use `match_reasons`.
    pub reason: String,
    pub processing_state: Option<String>,
    /// Codes, strongest first: `ocr_text`, `filename`, `folder_name`, `album`, `semantic`, `metadata`,
    /// `document_type`, `exif_date`, `date`, `indexed_text`, `recent`.
    pub match_reasons: Vec<String>,
    pub snippet: Option<SearchSnippetResponse>,
    /// The containing folder (for folder hits, the parent).
    pub folder_id: Option<String>,
    pub folder_name: Option<String>,
    pub mime_type: Option<String>,
    /// Assets only: `device`, `peer` (synced from another device), `telegram_inbox`, `telegram_import`.
    pub origin: Option<String>,
    /// Assets only.
    pub size_bytes: Option<i64>,
    /// When the asset, folder or album last changed (RFC 3339).
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchFacetResponse {
    #[serde(rename = "type")]
    pub type_: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchDeviceFacetResponse {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchResponse {
    pub items: Vec<SearchItemResponse>,
    pub facets: Vec<SearchFacetResponse>,
    pub next_cursor: Option<String>,
    /// Devices that added assets (the "Dispositivo" filter, `device_id`).
    pub devices: Vec<SearchDeviceFacetResponse>,
}

/// Lists the device facets of search.
pub type SourceDevices = Arc<dyn Fn(&SpaceScope) -> Result<Vec<SearchDeviceFacetResponse>, DomainError> + Send + Sync>;

#[derive(Clone)]
pub struct SearchRouteDependencies {
    pub search: Arc<SearchUseCase>,
    pub source_devices: Option<SourceDevices>,
}

/// The dependencies built for one `(embeddings_provider, smart search space_id)`.
struct SearchRouteCache {
    key: (String, Option<String>),
    dependencies: Arc<SearchRouteDependencies>,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/search", get(search))
}

/// The parsed query parameters of `GET /search`.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchParams {
    pub q: String,
    pub type_: Option<SearchResultType>,
    pub folder_id: Option<String>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub limit: i64,
    pub cursor: Option<String>,
    pub origin: Option<SearchOrigin>,
    pub device_id: Option<String>,
    pub space: Option<String>,
}

/// `origin` keeps assets this device got a given way (`device`, `peer`, `telegram`, `telegram_inbox`,
/// `telegram_import`); `device_id` keeps assets added from that device (`devices` lists the choices). Folders and
/// albums are left out while either is set. `space`: a space id, `personal` (default) or `all`.
pub async fn search(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let params = match _parse_params(&query) {
        Ok(params) => params,
        Err(issues) => return request_validation_response(&issues),
    };
    let scope = match state.services.space_access.scope(params.space.as_deref(), true).await {
        Ok(scope) => scope,
        Err(error) => return error_response(&headers, &error),
    };
    let result = async {
        let dependencies = _search_dependencies(&state).await?;
        let results = dependencies
            .search
            .execute(&SearchAssetsQuery {
                origin: params.origin,
                device_id: params.device_id.clone(),
                text: params.q.clone(),
                result_type: params.type_,
                folder_id: params.folder_id.clone(),
                date_from: params.date_from.map(_start_of_day),
                date_to: params.date_to.map(_end_of_day),
                limit: params.limit,
                cursor: params.cursor.clone(),
                scope: scope.clone(),
            })
            .await?;
        let devices = match &dependencies.source_devices {
            Some(source_devices) => source_devices(&scope)?,
            None => Vec::new(),
        };
        Ok::<_, DomainError>(SearchResponse {
            items: results.items.iter().map(_item_response).collect(),
            facets: results.facets.iter().map(_facet_response).collect(),
            next_cursor: results.next_cursor,
            devices,
        })
    }
    .await;
    match result {
        Ok(response) => ok_json(&response),
        // A cursor of another space.
        Err(error) if error.code == "validation_failed" => error_response(&headers, &error),
        // Search failures surface as internal errors.
        Err(error) => internal_server_error(&error),
    }
}

/// FastAPI's query validation of `GET /search` (every failing parameter is reported).
pub fn _parse_params(query: &QueryParams) -> Result<SearchParams, Vec<ValidationIssue>> {
    let mut issues = Vec::new();
    let type_ = _enum_param::<SearchResultType>(&mut issues, query, "type");
    let date_from = _date_param(&mut issues, query, "date_from");
    let date_to = _date_param(&mut issues, query, "date_to");
    let limit = query
        .bounded_integer("limit", 50, Some(1), Some(100))
        .map_err(|issue| issues.push(issue))
        .ok();
    let origin = _enum_param::<SearchOrigin>(&mut issues, query, "origin");
    let device_id = _bounded_str_param(&mut issues, query, "device_id", 64);
    let space = _bounded_str_param(&mut issues, query, "space", 64);
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(SearchParams {
        q: query.string("q").unwrap_or_default(),
        type_,
        folder_id: query.string("folder_id"),
        date_from,
        date_to,
        limit: limit.unwrap_or(50),
        cursor: query.string("cursor"),
        origin,
        device_id,
        space,
    })
}

fn _query_loc(name: &str) -> Vec<Value> {
    vec![Value::from("query"), Value::from(name)]
}

/// An enum query parameter (`Query()` typed with a `StrEnum`): Pydantic's `enum` error otherwise.
fn _enum_param<E>(issues: &mut Vec<ValidationIssue>, query: &QueryParams, name: &str) -> Option<E>
where
    E: Copy + 'static + EnumValues,
{
    let raw = query.get(name)?;
    if let Some(found) = E::all().iter().find(|member| member.value_str() == raw) {
        return Some(*found);
    }
    let quoted: Vec<String> = E::all()
        .iter()
        .map(|member| format!("'{}'", member.value_str()))
        .collect();
    let expected = match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    };
    issues.push(
        ValidationIssue::new(
            "enum",
            _query_loc(name),
            format!("Input should be {expected}"),
            Value::from(raw),
        )
        .with_ctx(json!({ "expected": expected })),
    );
    None
}

/// The `StrEnum` members a query parameter accepts.
trait EnumValues: Sized {
    fn all() -> &'static [Self];
    fn value_str(&self) -> &'static str;
}

impl EnumValues for SearchResultType {
    fn all() -> &'static [Self] {
        SearchResultType::ALL
    }

    fn value_str(&self) -> &'static str {
        self.as_str()
    }
}

impl EnumValues for SearchOrigin {
    fn all() -> &'static [Self] {
        SearchOrigin::ALL
    }

    fn value_str(&self) -> &'static str {
        self.as_str()
    }
}

/// A `date` query parameter (`YYYY-MM-DD`).
fn _date_param(issues: &mut Vec<ValidationIssue>, query: &QueryParams, name: &str) -> Option<NaiveDate> {
    let raw = query.get(name)?;
    match NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        Ok(date) => Some(date),
        Err(_) => {
            issues.push(
                ValidationIssue::new(
                    "date_from_datetime_parsing",
                    _query_loc(name),
                    "Input should be a valid date or datetime, invalid date separator, expected `-`",
                    Value::from(raw),
                )
                .with_ctx(json!({ "error": "invalid date separator, expected `-`" })),
            );
            None
        }
    }
}

/// `Query(max_length=n)` on an optional string.
fn _bounded_str_param(
    issues: &mut Vec<ValidationIssue>,
    query: &QueryParams,
    name: &str,
    max: usize,
) -> Option<String> {
    let raw = query.get(name)?;
    if raw.chars().count() > max {
        let unit = if max == 1 { "character" } else { "characters" };
        issues.push(
            ValidationIssue::new(
                "string_too_long",
                _query_loc(name),
                format!("String should have at most {max} {unit}"),
                Value::from(raw),
            )
            .with_ctx(json!({ "max_length": max })),
        );
        return None;
    }
    Some(raw.to_string())
}

/// Built once per embedding configuration. Smart search activation and removal change it while the API runs,
/// so every search compares the live `(embeddings_provider, space_id)` (two small reads) and rebuilds on change.
async fn _search_dependencies(state: &AppState) -> Result<Arc<SearchRouteDependencies>, DomainError> {
    if let Some(injected) = state
        .cache
        .get::<SearchRouteDependencies>(SEARCH_ROUTE_DEPENDENCIES_KEY)
    {
        return Ok(injected);
    }
    let key = live_embedding_key(state).await;
    if let Some(cached) = state.cache.get::<SearchRouteCache>(SEARCH_ROUTE_CACHE_KEY)
        && cached.key == key
    {
        return Ok(cached.dependencies.clone());
    }
    let dependencies = Arc::new(_build_search_dependencies(state, &key.0)?);
    state.cache.set(
        SEARCH_ROUTE_CACHE_KEY,
        Arc::new(SearchRouteCache {
            key,
            dependencies: dependencies.clone(),
        }),
    );
    Ok(dependencies)
}

fn _build_search_dependencies(state: &AppState, provider: &str) -> Result<SearchRouteDependencies, DomainError> {
    let settings = &state.settings;
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    let session_factory = try_session_factory(settings)?;
    // Queries go through the worker's embedding server (`<data_dir>/run/embedder.json`); the API never spawns one.
    let query_provider = build_query_provider(settings, default_model_ports(settings).0, Some(provider.to_string()));
    let vector_index = Arc::new(SQLiteVecSearchIndex::new(
        session_factory.clone(),
        clock.clone(),
        SQLiteVecSearchIndexOptions {
            dimensions: Some(settings.embedding_dimensions),
            ..Default::default()
        },
    )?);
    let details = SQLitePhotoDetails::new(session_factory.clone());
    let source_devices: SourceDevices = Arc::new(move |scope: &SpaceScope| {
        Ok(details
            .source_devices(scope)?
            .into_iter()
            .map(|device| SearchDeviceFacetResponse {
                id: device.id,
                name: device.name,
            })
            .collect())
    });
    let index = CompositeSearchIndex::new(
        session_factory.clone(),
        clock.clone(),
        Arc::new(SQLiteFTSSearchIndex::new(session_factory, clock)),
        Some(vector_index),
        Some(_query_embedding_provider(query_provider)),
    );
    Ok(SearchRouteDependencies {
        search: Arc::new(SearchUseCase::new(Arc::new(index))),
        source_devices: Some(source_devices),
    })
}

/// The query side of the provider `build_query_provider` chose.
fn _query_embedding_provider(provider: EmbeddingProvider) -> QueryEmbeddingProvider {
    match provider {
        EmbeddingProvider::LlamaCpp(llama) => QueryEmbeddingProvider::Current(Arc::new(LlamaQueryProvider(llama))),
        EmbeddingProvider::Mock(mock) => QueryEmbeddingProvider::Legacy(Arc::new(MockQueryProvider(mock))),
        EmbeddingProvider::Disabled(disabled) => {
            QueryEmbeddingProvider::Legacy(Arc::new(DisabledQueryProvider(disabled)))
        }
    }
}

struct LlamaQueryProvider(Arc<LlamaCppEmbeddingProvider>);

#[async_trait]
impl QueryEmbeddingProviderPort for LlamaQueryProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        EmbeddingProviderPort::is_enabled(self.0.as_ref()).await
    }

    fn space(&self) -> EmbeddingSpace {
        EmbeddingProviderPort::space(self.0.as_ref())
    }

    async fn embed_query(&self, text: &str) -> Result<Vector, DomainError> {
        EmbeddingProviderPort::embed_query(self.0.as_ref(), text).await
    }

    fn spec(&self) -> Option<ModelSpec> {
        Some(self.0.spec())
    }
}

struct MockQueryProvider(Arc<MockEmbeddingProvider>);

#[async_trait]
impl LegacyQueryEmbeddingProviderPort for MockQueryProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        self.0.is_enabled().await
    }

    async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
        self.0.embed_text(asset_id, text).await
    }
}

struct DisabledQueryProvider(Arc<DisabledEmbeddingProvider>);

#[async_trait]
impl LegacyQueryEmbeddingProviderPort for DisabledQueryProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        self.0.is_enabled().await
    }

    async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
        self.0.embed_text(asset_id, text).await
    }
}

pub fn _start_of_day(value: NaiveDate) -> DateTime<Utc> {
    value.and_time(NaiveTime::MIN).and_utc()
}

pub fn _end_of_day(value: NaiveDate) -> DateTime<Utc> {
    // End of day: 23:59:59.999999.
    let end = NaiveTime::from_hms_micro_opt(23, 59, 59, 999_999).unwrap_or(NaiveTime::MIN);
    value.and_time(end).and_utc()
}

pub fn _item_response(item: &SearchHit) -> SearchItemResponse {
    SearchItemResponse {
        id: item.id.clone(),
        space_id: item.space_id.clone(),
        type_: item.type_.as_str().to_string(),
        asset_id: item.asset_id.clone(),
        title: item.title.clone(),
        subtitle: item.subtitle.clone(),
        thumbnail_url: item.thumbnail_url.clone(),
        score: item.score,
        reason: item.reason.clone(),
        processing_state: item.processing_state.map(|state| state.as_str().to_string()),
        match_reasons: item
            .match_reasons
            .iter()
            .map(|reason| reason.as_str().to_string())
            .collect(),
        snippet: item.snippet.as_ref().map(|snippet| SearchSnippetResponse {
            text: snippet.text.clone(),
            highlights: snippet.highlights.clone(),
            source: snippet.source.as_str().to_string(),
        }),
        folder_id: item.folder_id.clone(),
        folder_name: item.folder_name.clone(),
        mime_type: item.mime_type.clone(),
        origin: item.origin.map(|origin| origin.as_str().to_string()),
        size_bytes: item.size_bytes,
        updated_at: isoformat_opt(item.updated_at.as_ref()),
    }
}

pub fn _facet_response(facet: &SearchFacet) -> SearchFacetResponse {
    SearchFacetResponse {
        type_: facet.type_.as_str().to_string(),
        count: facet.count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::assets::ProcessingState;
    use bento_domain::search::{MatchReason, SearchSnippet};
    use chrono::Timelike;

    fn params(query: &str) -> Result<SearchParams, Vec<ValidationIssue>> {
        _parse_params(&QueryParams::parse(Some(query)))
    }

    #[test]
    fn defaults_and_full_parameters() {
        let empty = params("").unwrap();
        assert_eq!(empty.q, "");
        assert_eq!(empty.limit, 50);
        assert!(empty.type_.is_none() && empty.origin.is_none() && empty.date_from.is_none());

        let full = params(
            "q=factura&type=pdf_page&folder_id=f1&date_from=2026-04-01&date_to=2026-04-30&limit=10&cursor=c\
             &origin=telegram_inbox&device_id=dev_1&space=all",
        )
        .unwrap();
        assert_eq!(full.q, "factura");
        assert_eq!(full.type_, Some(SearchResultType::PdfPage));
        assert_eq!(full.folder_id.as_deref(), Some("f1"));
        assert_eq!(full.date_from, NaiveDate::from_ymd_opt(2026, 4, 1));
        assert_eq!(full.limit, 10);
        assert_eq!(full.origin, Some(SearchOrigin::TelegramInbox));
        assert_eq!(full.device_id.as_deref(), Some("dev_1"));
        assert_eq!(full.space.as_deref(), Some("all"));
    }

    #[test]
    fn invalid_parameters_answer_422_issues() {
        let issues = params(
            "type=nope&limit=0&origin=x&date_from=ayer&device_id="
                .to_string()
                .as_str(),
        )
        .unwrap_err();
        let types: Vec<&str> = issues.iter().map(|issue| issue.type_.as_str()).collect();
        assert_eq!(
            types,
            ["enum", "date_from_datetime_parsing", "greater_than_equal", "enum"]
        );
        assert_eq!(issues[0].loc, vec![Value::from("query"), Value::from("type")]);
        assert!(issues[0].msg.starts_with("Input should be 'asset', 'folder'"));
        assert!(issues[0].msg.ends_with("or 'album'"));

        let too_long = params(&format!("space={}", "s".repeat(65))).unwrap_err();
        assert_eq!(too_long[0].type_, "string_too_long");
        assert_eq!(params("limit=101").unwrap_err()[0].type_, "less_than_equal");
    }

    #[test]
    fn day_bounds_cover_the_whole_day() {
        let day = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        assert_eq!(_start_of_day(day).to_rfc3339(), "2026-04-01T00:00:00+00:00");
        let end = _end_of_day(day);
        assert_eq!((end.hour(), end.minute(), end.second()), (23, 59, 59));
        assert_eq!(end.nanosecond(), 999_999_000);
    }

    #[test]
    fn item_response_shape() {
        let hit = SearchHit {
            id: "asset_api".into(),
            space_id: "personal".into(),
            type_: SearchResultType::PdfPage,
            title: "factura-api.pdf".into(),
            score: 1.0,
            reason: "Coincide con el nombre".into(),
            asset_id: Some("asset_api".into()),
            subtitle: None,
            thumbnail_url: None,
            processing_state: Some(ProcessingState::Indexed),
            match_reasons: vec![MatchReason::Filename],
            snippet: Some(SearchSnippet {
                text: "factura-api.pdf".into(),
                highlights: vec![(0, 7)],
                source: MatchReason::Filename,
            }),
            folder_id: None,
            folder_name: None,
            mime_type: Some("application/pdf".into()),
            origin: Some(SearchOrigin::Device),
            size_bytes: Some(128),
            updated_at: Some(chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 4, 1, 9, 30, 0).unwrap()),
        };
        assert_eq!(
            serde_json::to_value(_item_response(&hit)).unwrap(),
            json!({
                "id": "asset_api",
                "space_id": "personal",
                "type": "pdf_page",
                "asset_id": "asset_api",
                "title": "factura-api.pdf",
                "subtitle": null,
                "thumbnail_url": null,
                "score": 1.0,
                "reason": "Coincide con el nombre",
                "processing_state": "indexed",
                "match_reasons": ["filename"],
                "snippet": {"text": "factura-api.pdf", "highlights": [[0, 7]], "source": "filename"},
                "folder_id": null,
                "folder_name": null,
                "mime_type": "application/pdf",
                "origin": "device",
                "size_bytes": 128,
                "updated_at": "2026-04-01T09:30:00+00:00",
            })
        );
        let facet = SearchFacet {
            type_: SearchResultType::PdfPage,
            count: 1,
        };
        assert_eq!(
            serde_json::to_value(_facet_response(&facet)).unwrap(),
            json!({"type": "pdf_page", "count": 1})
        );
    }

    #[tokio::test]
    async fn search_validates_the_space_and_the_query() {
        use crate::routes_sync::test_app::{app, call};
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), "local");
        let (status, body) = call(&app, "GET", "/api/search?q=factura&space=family", None).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "space_not_found");
        let (status, body) = call(&app, "GET", "/api/search?limit=0", None).await;
        assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["detail"][0]["loc"], json!(["query", "limit"]));
    }
}
