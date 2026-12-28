//! Journey 22 (the relay is unreachable, so the new device asks through the Sync channel) and the 24 h rule of 25.
//!
//! The steps share one world and run in order as one test.
//! Multi-process: ignored by default; run with `cargo test -p bento-cli --test e2e_fallback -- --ignored`.

mod e2e_support;

use e2e_support::*;
use reqwest::Method;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "e2e: multi-process journeys; run with --ignored"]
async fn relay_unavailable_fallback_journeys() {
    let root = tempfile::tempdir().unwrap();
    // Nothing listens on this port: the configured relay is unavailable.
    let world = World::new(root.path(), &format!("ws://127.0.0.1:{}", free_port()));

    let (mut a, b) = journey_22_relay_unavailable_pairs_through_the_sync_channel(&world).await;
    journey_22_rejected_request_leaves_the_device_locked(&world, &a).await;
    journey_25_removal_from_a_session_younger_than_24_hours_still_rotates_the_keys(&mut a, &b).await;
}

async fn first_pair_request(a: &Device) -> Value {
    wait_until(
        async || items(&a.get("/pairing/requests").await).into_iter().next(),
        30.0,
        0.2,
        || "pair_request on A".into(),
    )
    .await
}

async fn journey_22_relay_unavailable_pairs_through_the_sync_channel(world: &World) -> (Device, Device) {
    let a = world.device("a", DeviceOptions::default()).await;
    a.sign_in_with_qr().await;
    a.post("/vault", Value::Null).await;
    let content = unique_bytes("respaldo-fallback");
    let document = a.upload("fallback.txt", &content, "text/plain", "drive").await;
    let document_id = s(&document["id"]);
    wait_for_remote_upload(&a, &document_id, 40.0).await;

    let unavailable = a.request(Method::POST, "/pairing/host", None, &[409, 502, 503]).await;
    assert_eq!(unavailable.json()["error"]["code"], "pairing_relay_unavailable");

    let b = world.device("b", DeviceOptions::default()).await;
    b.sign_in_with_qr().await;
    assert_eq!(b.get("/vault").await["state"], "locked");
    let asked = b.post("/pairing/request", Value::Null).await;
    assert!(
        asked["role"] == "guest" && asked["transport"] == "telegram" && asked["code"].is_null(),
        "{asked}"
    );

    let request = first_pair_request(&a).await;
    assert!(
        PLATFORMS.contains(&request["platform"].as_str().unwrap_or_default()),
        "{request}"
    );
    assert!(request["device_name"].as_str().is_some_and(|name| !name.is_empty()));
    let request_id = s(&request["id"]);
    let reviewed = a
        .post(&format!("/pairing/requests/{request_id}/review"), Value::Null)
        .await;
    assert!(
        reviewed["role"] == "host" && reviewed["transport"] == "telegram",
        "{reviewed}"
    );
    assert_eq!(reviewed["sas"].as_array().map(Vec::len), Some(4));
    let asked_id = s(&asked["id"]);
    let guest_view = wait_for_pairing(&b, &asked_id, &["awaiting_approval"], 30.0).await;
    assert_eq!(guest_view["sas"], reviewed["sas"]);
    assert!(guest_view["number"].is_u64(), "{guest_view}");
    assert!(reviewed["number"].is_null(), "the host never shows the number");
    assert_eq!(reviewed["number_entry"], true);

    // The person types the guest's number on the host and confirms on the guest: the guest only opens a grant
    // bound to the offer it confirmed.
    b.post(&format!("/pairing/{asked_id}/confirm"), Value::Null).await;
    a.post(
        &format!("/pairing/requests/{request_id}/approve"),
        serde_json::json!({ "number": guest_view["number"] }),
    )
    .await;
    wait_for_pairing(&a, &s(&reviewed["id"]), &["completed"], 40.0).await;
    wait_for_pairing(&b, &asked_id, &["completed"], 40.0).await;
    wait_for_vault_ready(&b, 40.0).await;
    assert_eq!(wait_for_named_asset(&b, "fallback.txt", 40.0).await, document_id);
    assert_eq!(b.download(&document_id).await, content);
    assert_eq!(items(&a.get("/devices").await).len(), 2);
    assert!(items(&a.get("/pairing/requests").await).is_empty());
    (a, b)
}

async fn journey_22_rejected_request_leaves_the_device_locked(world: &World, a: &Device) {
    let c = world.device("c", DeviceOptions::default()).await;
    c.sign_in_with_qr().await;
    let asked = c.post("/pairing/request", Value::Null).await;
    let request = first_pair_request(a).await;
    a.post(&format!("/pairing/requests/{}/reject", s(&request["id"])), Value::Null)
        .await;
    wait_for_pairing(&c, &s(&asked["id"]), &["rejected"], 30.0).await;
    assert_eq!(c.get("/vault").await["state"], "locked");
}

async fn journey_25_removal_from_a_session_younger_than_24_hours_still_rotates_the_keys(a: &mut Device, b: &Device) {
    a.stop();
    // Telegram refuses to close other sessions.
    a.extra_env
        .insert("BENTO_FAKE_TELEGRAM_SESSION_TOO_NEW".into(), "1".into());
    a.start(true).await;
    let devices = items(&a.get("/devices").await);
    let target = devices.iter().find(|item| item["current"] == false).unwrap();

    let removal = a.delete(&format!("/devices/{}", s(&target["id"]))).await;
    assert_eq!(removal["telegram_session_closed"], false);
    assert!(removal["recovery_code"].as_str().is_some_and(|code| !code.is_empty()));
    assert!(!removal["recovery_qr"]["rows"].as_array().unwrap().is_empty());
    assert_eq!(
        a.post(
            "/vault/recovery-code/verify",
            json!({"recovery_code": removal["recovery_code"]})
        )
        .await,
        json!({"valid": true})
    );
    // the session stays open; the keys no longer open new data
    assert_eq!(b.get("/account").await["step"], "authorized");
    let secret = a
        .upload(
            "despues-de-24h.txt",
            &unique_bytes("despues-de-24h"),
            "text/plain",
            "drive",
        )
        .await;
    wait_for_remote_upload(a, &s(&secret["id"]), 40.0).await;
    assert_absent_for(b, "despues-de-24h.txt", 5.0).await;
}
