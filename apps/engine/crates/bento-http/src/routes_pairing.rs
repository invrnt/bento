//! Pairing endpoints (`docs/api/telegram-first-endpoints.md`
//! § Pairing) and their composition root.
//!
//! Responses never include login tokens, keys, or the peer's secrets. The only pairing secret ever
//! returned is this device's own code (with its link and QR) while its session is live: the code a
//! `/pairing/host` session shows, or the one a `/pairing/show-code` guest shows. A `/pairing/add-device`
//! host never echoes the code it scanned.

use std::sync::{Arc, Mutex, OnceLock, Weak};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use bento_adapters::db::Database;
use bento_adapters::pairing::{HttpPhoneMailbox, WebSocketPairingRelay, WebSocketPairingRelayOptions};
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::security::phone_mailbox::PhoneMailboxCrypto;
use bento_adapters::security::verify_commitment;
use bento_adapters::sync::SQLiteSyncStateStore;
use bento_application::devices::DeviceService;
use bento_application::pairing::core::PairingDeps;
use bento_application::pairing::{
    LocalDeviceInfo, PairingRequestView, PairingService, PairingView, PhoneDeps, PhoneMailboxStatus,
};
use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;
use bento_domain::pairing::PairingRole;
use bento_infrastructure::mtproto::wiring::try_session_factory;
use bento_infrastructure::runtime::get_telegram_runtime;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::spaces::SpacesDeviceRemoved;
use bento_ports::pairing::PushTarget;
use bento_ports::vault::VaultSessionPort;

use crate::main_module::AppState;
use crate::qr::{QrMatrix, qr_matrix};
use crate::routes_common::_settings;
use crate::routes_system::support::{
    check_max_length, check_min_length, error_body, isoformat, parse_body, request_id, try_app_cached,
};

// Composition ----------------------------------------------------------------------------------

/// Sign-in with my phone through relay mailboxes. Off: devices neither register in nor read their number's mailbox,
/// and "Sign in with my phone" falls back to signing in to Telegram first and asking over the Sync channel.
const PHONE_MAILBOX_ENABLED: bool = false;

fn live_services() -> &'static Mutex<Vec<Weak<PairingService>>> {
    static LIVE: OnceLock<Mutex<Vec<Weak<PairingService>>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Closes every live pairing session (relay sockets, pending exchanges). The app calls it on shutdown.
pub async fn _close_pairing_sessions() {
    let services: Vec<Arc<PairingService>> = match live_services().lock() {
        Ok(mut guard) => {
            guard.retain(|service| service.strong_count() > 0);
            guard.iter().filter_map(Weak::upgrade).collect()
        }
        Err(_) => Vec::new(),
    };
    for service in services {
        let _ = service.close().await;
    }
}

pub struct PairingComponents {
    pub pairing: Arc<PairingService>,
    pub devices: Arc<DeviceService>,
}

/// Wire pairing and device management from the Stage 15 factories. Not available in local-only mode.
pub fn build_pairing_components(state: &AppState) -> Result<PairingComponents, DomainError> {
    let settings = _settings(state);
    if settings.storage_backend.to_string() == "local" {
        return Err(DomainError::telegram_not_configured());
    }
    let services = &state.services;
    let key_store = services.key_store()?;
    let Some(runtime) = get_telegram_runtime(&settings, key_store.clone())? else {
        return Err(DomainError::telegram_not_configured());
    };
    let vault: Arc<dyn VaultSessionPort> = services.vault_session.clone();
    let vault_crypto = services.vault_crypto.clone();
    let session_factory = device_session_factory(&settings)?;
    let devices = Arc::new(SQLiteDeviceRepository::new(session_factory.clone()));
    let pairing = Arc::new(PairingService::new(PairingDeps {
        relay: Arc::new(WebSocketPairingRelay::new(
            &settings.relay_url,
            WebSocketPairingRelayOptions::default(),
        )),
        crypto: services.pairing_crypto.clone(),
        vault_crypto: vault_crypto.clone(),
        vault: vault.clone(),
        account: runtime.account.clone(),
        transport: runtime.transport.clone(),
        devices: devices.clone(),
        verify_commitment: Arc::new(verify_commitment),
        local_device: local_device_info(&settings).into(),
        sync_state: Some(Arc::new(SQLiteSyncStateStore::new(session_factory))),
        timeouts: None,
        clock: None,
        notifier: Some(services.notifier.clone()),
        phone: PHONE_MAILBOX_ENABLED.then(|| PhoneDeps {
            mailbox: Arc::new(HttpPhoneMailbox::new(&settings.relay_url)),
            crypto: Arc::new(PhoneMailboxCrypto::new()),
            key_store: key_store.clone(),
        }),
    }));
    if let Ok(mut live) = live_services().lock() {
        live.retain(|service| service.strong_count() > 0);
        live.push(Arc::downgrade(&pairing));
    }
    let mut devices = DeviceService::new(
        devices,
        vault,
        runtime.account.clone(),
        runtime.transport.clone(),
        vault_crypto,
        None,
    );
    if let Some(spaces) = services.shared_spaces()? {
        devices = devices.with_removed_hook(Arc::new(SpacesDeviceRemoved::new(spaces, services.jobs_queue.clone())));
    }
    Ok(PairingComponents {
        pairing,
        devices: Arc::new(devices),
    })
}

/// Database handle for the `devices` table, with sync change capture installed.
pub fn device_session_factory(settings: &Settings) -> Result<Database, DomainError> {
    try_session_factory(settings)
}

pub fn local_device_info(settings: &Settings) -> LocalDeviceInfo {
    let (platform, label) = _platform(settings);
    let hostname = _hostname();
    let hostname = hostname.split('.').next().unwrap_or_default().trim().to_owned();
    let hostname = if hostname.is_empty() {
        "Bento".to_owned()
    } else {
        hostname
    };
    let configured = settings.device_name.trim().to_owned();
    let name = if configured.is_empty() {
        format!("{hostname} · {label}")
    } else {
        configured
    };
    LocalDeviceInfo {
        name: name.chars().take(64).collect(),
        platform,
        app_version: settings.app_version.to_string(),
    }
}

fn _hostname() -> String {
    if let Ok(name) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        return name.trim().to_owned();
    }
    for variable in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(name) = std::env::var(variable) {
            return name.trim().to_owned();
        }
    }
    if let Ok(name) = std::fs::read_to_string("/etc/hostname") {
        return name.trim().to_owned();
    }
    String::new()
}

fn _platform(settings: &Settings) -> (DevicePlatform, String) {
    if settings.platform.to_string() == "android" || cfg!(target_os = "android") {
        return (DevicePlatform::Android, "Android".to_owned());
    }
    match std::env::consts::OS {
        "linux" => (DevicePlatform::Linux, "Linux".to_owned()),
        "macos" => (DevicePlatform::Macos, "macOS".to_owned()),
        "windows" => (DevicePlatform::Windows, "Windows".to_owned()),
        other => (DevicePlatform::Other, other.to_owned()),
    }
}

/// The components, built once per app. A configuration that cannot pair (local-only, no Telegram runtime) is
/// an error every route reports through the error model, and is retried on the
/// next request.
pub fn pairing_components(state: &AppState) -> Result<Arc<PairingComponents>, DomainError> {
    try_app_cached(state, || build_pairing_components(state))
}

pub fn get_pairing_service(state: &AppState) -> Result<Arc<PairingService>, DomainError> {
    pairing_components(state).map(|components| components.pairing.clone())
}

pub fn get_device_service(state: &AppState) -> Result<Arc<DeviceService>, DomainError> {
    pairing_components(state).map(|components| components.devices.clone())
}

// Schemas --------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairingPeerResponse {
    pub device_name: String,
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairingErrorResponse {
    pub code: String,
    pub message: String,
}

/// Shown by a Sync-channel guest next to the emojis; `devices_count` is the host's unverified claim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairingVaultResponse {
    pub created_at: Option<String>,
    pub devices_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairingResponse {
    pub id: String,
    pub role: String,
    pub transport: String,
    pub state: String,
    pub code: Option<String>,
    pub link: Option<String>,
    pub web_link: Option<String>,
    pub qr: Option<QrMatrix>,
    pub expires_at: String,
    pub peer: Option<PairingPeerResponse>,
    pub sas: Option<Vec<String>>,
    pub telegram_qr: Option<QrMatrix>,
    pub error: Option<PairingErrorResponse>,
    pub vault: Option<PairingVaultResponse>,
    /// Sync-channel pairing with number confirmation: the number to show (guest) or to find (host).
    pub number: Option<u8>,
    /// Host only: the number and two decoys, in the order to show them.
    pub number_choices: Option<Vec<u8>>,
    /// Guest only: the other device approved; the person confirms here that it was them.
    pub host_approved: bool,
    /// Guest only: started from "Sign in with my phone".
    pub via_phone: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PairingJoinRequest {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PairingPhoneRequest {
    pub phone: String,
}

/// `PUT /pairing/phone/registration`: `push` absent keeps the push address, `null` clears it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct PhoneRegistrationRequest {
    #[serde(default, deserialize_with = "present")]
    pub push: Option<Option<PushTarget>>,
}

fn present<'de, D>(deserializer: D) -> Result<Option<Option<PushTarget>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<PushTarget>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PhoneRegistrationResponse {
    pub registered: bool,
    pub push: bool,
}

/// Optional body of the approve routes: the number the person picked, required when the session shows choices.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct PairingApproveRequest {
    #[serde(default)]
    pub number: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairingRequestItem {
    pub id: String,
    pub device_name: String,
    pub platform: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairingRequestsResponse {
    pub items: Vec<PairingRequestItem>,
}

// Routes ---------------------------------------------------------------------------------------
// `/pairing/requests…` are static segments, so axum never captures them as a `{pairing_id}`.

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/pairing/requests", get(list_pairing_requests))
        .route("/pairing/requests/{request_id}/review", post(review_pairing_request))
        .route("/pairing/requests/{request_id}/approve", post(approve_pairing_request))
        .route("/pairing/requests/{request_id}/reject", post(reject_pairing_request))
        .route("/pairing/host", post(host_pairing))
        .route("/pairing/join", post(join_pairing))
        .route("/pairing/show-code", post(show_pairing_code))
        .route("/pairing/add-device", post(add_device_by_code))
        .route("/pairing/request", post(request_pairing))
        .route("/pairing/phone", post(sign_in_with_phone))
        .route(
            "/pairing/phone/registration",
            get(phone_registration).put(register_phone).delete(unregister_phone),
        )
        .route("/pairing/phone/wake", post(wake_for_phone_requests))
        .route("/pairing/{pairing_id}", get(get_pairing).delete(cancel_pairing))
        .route("/pairing/{pairing_id}/approve", post(approve_pairing))
        .route("/pairing/{pairing_id}/confirm", post(confirm_pairing))
        .route("/pairing/{pairing_id}/reject", post(reject_pairing))
}

async fn list_pairing_requests(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.list_requests().await }.await;
    match result {
        Ok(items) => Json(PairingRequestsResponse {
            items: items.iter().map(_request_item).collect(),
        })
        .into_response(),
        Err(error) => domain_error_response(&headers, &error),
    }
}

async fn review_pairing_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async { get_pairing_service(&state)?.review_request(&request_id).await }.await;
    _respond(&state, &headers, result)
}

async fn approve_pairing_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let number = match _approve_body(&body) {
        Ok(number) => number,
        Err(response) => return response,
    };
    let result = async { get_pairing_service(&state)?.approve_request(&request_id, number).await }.await;
    _respond(&state, &headers, result)
}

async fn reject_pairing_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async { get_pairing_service(&state)?.reject_request(&request_id).await }.await;
    _respond(&state, &headers, result)
}

async fn host_pairing(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.host().await }.await;
    _respond(&state, &headers, result)
}

async fn join_pairing(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body = match _join_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async { get_pairing_service(&state)?.join(&body.code).await }.await;
    _respond(&state, &headers, result)
}

/// New device: open a room and show a code (`bento://add` QR) for an existing device to scan.
async fn show_pairing_code(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.show_code().await }.await;
    _respond(&state, &headers, result)
}

/// Existing device: join the room of the code a new device shows. Only from the in-app scanner/field.
async fn add_device_by_code(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body = match _join_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async { get_pairing_service(&state)?.add_device(&body.code).await }.await;
    _respond(&state, &headers, result)
}

async fn request_pairing(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.request_access().await }.await;
    _respond(&state, &headers, result)
}

/// New device: ask the devices of the account with this phone number (relay mailbox).
async fn sign_in_with_phone(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: PairingPhoneRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = check_max_length(&["body", "phone"], Some(&body.phone), 32) {
        return response;
    }
    let result = async { get_pairing_service(&state)?.sign_in_with_phone(&body.phone).await }.await;
    _respond(&state, &headers, result)
}

fn _phone_status(result: Result<PhoneMailboxStatus, DomainError>, headers: &HeaderMap) -> Response {
    match result {
        Ok(status) => Json(PhoneRegistrationResponse {
            registered: status.registered,
            push: status.push,
        })
        .into_response(),
        Err(error) => domain_error_response(headers, &error),
    }
}

async fn phone_registration(State(state): State<AppState>, headers: HeaderMap) -> Response {
    _phone_status(
        get_pairing_service(&state).map(|service| service.phone_status()),
        &headers,
    )
}

/// Existing device: register (or renew) in its account's phone mailbox, optionally with a push address.
async fn register_phone(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: PhoneRegistrationRequest = if body.iter().all(u8::is_ascii_whitespace) {
        PhoneRegistrationRequest::default()
    } else {
        match parse_body(&body) {
            Ok(body) => body,
            Err(response) => return response,
        }
    };
    let result = async { get_pairing_service(&state)?.register_phone(body.push).await }.await;
    _phone_status(result, &headers)
}

async fn unregister_phone(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.unregister_phone().await }.await;
    _phone_status(result, &headers)
}

/// A push woke this device: read the phone mailbox now and list the pending requests.
async fn wake_for_phone_requests(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.wake_for_phone_requests().await }.await;
    match result {
        Ok(items) => Json(PairingRequestsResponse {
            items: items.iter().map(_request_item).collect(),
        })
        .into_response(),
        Err(error) => domain_error_response(&headers, &error),
    }
}

async fn get_pairing(State(state): State<AppState>, Path(pairing_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.get(&pairing_id).await }.await;
    _respond(&state, &headers, result)
}

async fn approve_pairing(
    State(state): State<AppState>,
    Path(pairing_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let number = match _approve_body(&body) {
        Ok(number) => number,
        Err(response) => return response,
    };
    let result = async {
        get_pairing_service(&state)?
            .approve_with_number(&pairing_id, number)
            .await
    }
    .await;
    _respond(&state, &headers, result)
}

/// Guest of the Sync-channel fallback: the emojis match, so accept the grant of this exchange.
async fn confirm_pairing(
    State(state): State<AppState>,
    Path(pairing_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async { get_pairing_service(&state)?.confirm(&pairing_id).await }.await;
    _respond(&state, &headers, result)
}

async fn reject_pairing(State(state): State<AppState>, Path(pairing_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.reject(&pairing_id).await }.await;
    _respond(&state, &headers, result)
}

async fn cancel_pairing(State(state): State<AppState>, Path(pairing_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async { get_pairing_service(&state)?.cancel(&pairing_id).await }.await;
    _respond(&state, &headers, result)
}

fn _join_body(body: &Bytes) -> Result<PairingJoinRequest, Response> {
    let body: PairingJoinRequest = parse_body(body)?;
    check_min_length(&["body", "code"], &body.code, 1)?;
    check_max_length(&["body", "code"], Some(&body.code), 512)?;
    Ok(body)
}

/// An empty (or `null`) body approves without a number (relay pairing, emoji confirmation).
fn _approve_body(body: &Bytes) -> Result<Option<u8>, Response> {
    if body.iter().all(u8::is_ascii_whitespace) || body.trim_ascii() == b"null" {
        return Ok(None);
    }
    let body: PairingApproveRequest = parse_body(body)?;
    Ok(body.number)
}

// Mapping --------------------------------------------------------------------------------------

fn _respond(state: &AppState, headers: &HeaderMap, result: Result<PairingView, DomainError>) -> Response {
    match result {
        Ok(view) => {
            let settings = _settings(state);
            Json(pairing_response(&view, &settings.public_site_url.to_string())).into_response()
        }
        Err(error) => domain_error_response(headers, &error),
    }
}

/// The view as the API shows it. `site_url` is the public site (`BENTO_PUBLIC_SITE_URL`); empty means none.
pub fn pairing_response(view: &PairingView, site_url: &str) -> PairingResponse {
    let session = &view.session;
    let code = session.code.as_ref();
    let mut web_link: Option<String> = None;
    let mut link: Option<String> = None;
    if let Some(code) = code {
        if session.role == PairingRole::Guest {
            // A new device showing its code: `bento://add` only, so a phone's system camera never opens it as a join.
            link = Some(code.add_link());
        } else {
            // With a public site configured, the link (and the QR) is the verified https App Link; else the custom
            // scheme.
            web_link = if site_url.trim().is_empty() {
                None
            } else {
                Some(code.web_link(site_url))
            };
            link = Some(web_link.clone().unwrap_or_else(|| code.link()));
        }
    }
    PairingResponse {
        id: session.id.clone(),
        role: session.role.as_str().to_owned(),
        transport: session.transport.as_str().to_owned(),
        state: session.state.as_str().to_owned(),
        code: code.map(|code| code.format()),
        qr: link.as_deref().map(|link| qr_matrix(link, true)),
        link,
        web_link,
        expires_at: isoformat(&session.expires_at),
        peer: session.peer.as_ref().map(|peer| PairingPeerResponse {
            device_name: peer.device_name.clone(),
            platform: peer.platform.clone(),
        }),
        sas: session.sas.as_ref().map(|sas| sas.iter().cloned().collect()),
        telegram_qr: view
            .telegram_login_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .map(|url| qr_matrix(url, true)),
        error: session.error_code.as_ref().map(|error_code| PairingErrorResponse {
            code: error_code.clone(),
            message: view
                .error_message
                .clone()
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| "Pairing failed".to_owned()),
        }),
        vault: session.vault.as_ref().map(|vault| PairingVaultResponse {
            created_at: vault.created_at.as_ref().map(isoformat),
            devices_count: vault.devices_count,
        }),
        number: session.sas_number,
        number_choices: session.number_choices.clone(),
        host_approved: session.host_approved,
        via_phone: session.via_phone,
    }
}

fn _request_item(item: &PairingRequestView) -> PairingRequestItem {
    PairingRequestItem {
        id: item.id.clone(),
        device_name: item.device_name.clone(),
        platform: item.platform.as_str().to_owned(),
        created_at: isoformat(&item.created_at),
    }
}

const _NOT_FOUND: &[&str] = &[
    "pairing_not_found",
    "pairing_request_not_found",
    "pairing_room_not_found",
    "device_not_found",
];
const _CONFLICT: &[&str] = &[
    "pairing_state_conflict",
    "pairing_already_paired",
    "pairing_room_full",
    "pairing_nameplate_taken",
    "pairing_expired",
    "pairing_request_expired",
    "pairing_vault_ambiguous",
    "pairing_device_removed",
    "vault_locked",
    "vault_not_found",
    "telegram_not_authorized",
    "device_is_current",
    "device_removed",
];
const _TOO_MANY: &[&str] = &["pairing_rate_limited", "telegram_flood_wait"];
const _UNAVAILABLE: &[&str] = &[
    "pairing_relay_unavailable",
    "telegram_not_configured",
    "telegram_not_available",
    "telegram_network",
    "storage_unavailable",
    "device_rotation_incomplete",
];

pub fn pairing_status_code(code: &str) -> StatusCode {
    if _NOT_FOUND.contains(&code) {
        StatusCode::NOT_FOUND
    } else if _CONFLICT.contains(&code) {
        StatusCode::CONFLICT
    } else if _TOO_MANY.contains(&code) {
        StatusCode::TOO_MANY_REQUESTS
    } else if _UNAVAILABLE.contains(&code) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_REQUEST
    }
}

/// Error model of `api/error-model.md` for pairing and device routes.
pub fn domain_error_response(headers: &HeaderMap, error: &DomainError) -> Response {
    error_body(pairing_status_code(&error.code), error, request_id(headers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_follow_the_error_model() {
        assert_eq!(pairing_status_code("pairing_not_found"), StatusCode::NOT_FOUND);
        assert_eq!(pairing_status_code("device_not_found"), StatusCode::NOT_FOUND);
        assert_eq!(pairing_status_code("pairing_expired"), StatusCode::CONFLICT);
        assert_eq!(pairing_status_code("vault_locked"), StatusCode::CONFLICT);
        assert_eq!(
            pairing_status_code("pairing_rate_limited"),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            pairing_status_code("telegram_not_configured"),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(pairing_status_code("pairing_code_invalid"), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn join_body_is_bounded() {
        assert!(_join_body(&Bytes::from_static(br#"{"code":""}"#)).is_err());
        let long = format!(r#"{{"code":"{}"}}"#, "a".repeat(513));
        assert!(_join_body(&Bytes::from(long)).is_err());
        assert_eq!(
            _join_body(&Bytes::from_static(br#"{"code":"7-abc"}"#)).unwrap().code,
            "7-abc"
        );
    }

    #[test]
    fn error_body_keeps_the_request_id() {
        let mut headers = HeaderMap::new();
        headers.insert("x-request-id", "req-1".parse().unwrap());
        let response = domain_error_response(&headers, &DomainError::telegram_not_configured());
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
