//! Shared spaces over real devices: signing people in, admitting them, waiting for what the workers do on their own,
//! and posting what only a hostile client would.
#![allow(dead_code)]

use std::sync::Arc;

use bento_adapters::db::engine::{Database, DbError, create_session_factory, sqlite_url};
use bento_adapters::fake_telegram::{FAKE_LOGIN_CODE, FakeTelegramOptions};
use bento_adapters::security::key_store::InMemoryKeyStore;
use bento_adapters::security::space_crypto::SpaceCrypto;
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_membership::{
    MemberKeys, key_store_id, keyring_from_json, keyring_store_name, member_store_name,
};
use bento_domain::sync::{SyncBatch, SyncEntity, SyncMessageKind, SyncOpKind, SyncOperation};
use bento_domain::vault::VaultLayout;
use bento_infrastructure::mtproto::wiring;
use bento_infrastructure::runtime::{FakeTelegramRuntimeOptions, TelegramRuntime, create_fake_telegram_runtime};
use bento_infrastructure::settings::Settings;
use bento_ports::security::SpaceCryptoPort;
use chrono::{Duration, SecondsFormat, Utc};
use reqwest::Method;
use serde_json::{Value, json};

use super::*;

pub const ANA: i64 = 777000001;
pub const CARLOS: i64 = 777000002;
pub const BETO: i64 = 777000003;

/// What the devices do on their own: a supervisor tick or two and a sync cycle.
pub const SETTLE_SECONDS: f64 = 120.0;

// People ------------------------------------------------------------------------------------------

/// A started, signed-out device of `person` with shared spaces on.
pub async fn spaces_device(world: &World, person: &str, name: &str) -> Device {
    let mut device = new_spaces_device(world, person, name);
    device.start(true).await;
    device
}

pub fn new_spaces_device(world: &World, person: &str, name: &str) -> Device {
    let mut device = world.person_device(person, name);
    device.extra_env.insert("BENTO_SPACES_ENABLED".into(), "true".into());
    device
}

/// The first device of `person`, with a new vault its sync is attached to. Returns its recovery code.
pub async fn first_device(world: &World, person: &str, name: &str) -> (Device, String) {
    let device = spaces_device(world, person, name).await;
    device.sign_in_with_qr().await;
    let created = device.post("/vault", Value::Null).await;
    assert_eq!(created["vault"]["state"], "ready", "{created}");
    let recovery_code = s(&created["recovery_code"]);
    settle_until(
        &[],
        async || (device.get("/spaces").await["can_create"] == true).then_some(()),
        &format!("{person}'s vault ready for spaces"),
    )
    .await;
    (device, recovery_code)
}

// Waiting -----------------------------------------------------------------------------------------

/// Make this device's worker look at its spaces now instead of at its next tick (up to a minute away). It changes
/// nothing: the space does not exist.
pub async fn nudge(device: &Device) {
    device
        .request(Method::PATCH, "/spaces/none", Some(json!({"notify": true})), &[404])
        .await;
}

/// [`wait_until`] that keeps the workers of `devices` busy meanwhile.
pub async fn settle_until<T>(devices: &[&Device], mut probe: impl AsyncFnMut() -> Option<T>, what: &str) -> T {
    wait_until(
        async || {
            if let Some(found) = probe().await {
                return Some(found);
            }
            for device in devices {
                nudge(device).await;
            }
            None
        },
        SETTLE_SECONDS,
        1.0,
        || what.to_string(),
    )
    .await
}

/// `space_id` as `device` lists it.
pub async fn listed(device: &Device, space_id: &str) -> Option<Value> {
    let spaces = items(&device.get("/spaces").await);
    spaces.into_iter().find(|space| space["id"] == space_id)
}

pub async fn wait_for_active_space(device: &Device, space_id: &str) -> Value {
    settle_until(
        &[device],
        async || {
            listed(device, space_id)
                .await
                .filter(|space| space["state"] == "active" && space["bootstrap"].is_null() && space["error"].is_null())
        },
        &format!("the space on {}", device.name),
    )
    .await
}

/// User ids of the active members `device` knows.
pub async fn member_ids(device: &Device, space_id: &str) -> Vec<i64> {
    let mut ids: Vec<i64> = items(&device.get(&format!("/spaces/{space_id}/members")).await)
        .iter()
        .map(|member| member["user_id"].as_i64().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

pub async fn member(device: &Device, space_id: &str, user_id: i64) -> Value {
    let path = format!("/spaces/{space_id}/members?include_former=true");
    items(&device.get(&path).await)
        .into_iter()
        .find(|member| member["user_id"] == user_id)
        .unwrap_or_else(|| panic!("{} knows no member {user_id}", device.name))
}

pub async fn attention(device: &Device, kind: &str) -> Vec<Value> {
    let activity = device.get("/activity").await;
    let all = activity["attention"].as_array().cloned().unwrap_or_default();
    all.into_iter().filter(|item| item["kind"] == kind).collect()
}

pub async fn wait_for_asset(device: &Device, asset_id: &str) -> Value {
    settle_until(
        &[],
        async || device.asset(asset_id).await,
        &format!("{asset_id} on {}", device.name),
    )
    .await
}

// The journeys' steps -----------------------------------------------------------------------------

pub async fn create_space(owner: &Device, name: &str) -> String {
    let space = owner.post("/spaces", json!({"name": name, "color": "green"})).await;
    assert_eq!(space["role"], "owner", "{space}");
    assert_eq!(space["name"], name);
    s(&space["id"])
}

/// An invitation, once the space's first batch is out (`space_sync_pending` until then).
pub async fn create_invite(owner: &Device, space_id: &str) -> Value {
    settle_until(
        &[owner],
        async || {
            let answer = owner
                .request(Method::POST, &format!("/spaces/{space_id}/invites"), None, &[200, 409])
                .await;
            let body = answer.json();
            if answer.status.as_u16() == 200 {
                return Some(body);
            }
            assert_eq!(body["error"]["code"], "space_sync_pending", "{body}");
            None
        },
        "an invitation",
    )
    .await
}

/// `guest` asks to join `space_id` and `owner` lets them in; ends when both list them as a member. Returns the join
/// and the link it used.
pub async fn admit(owner: &Device, guest: &Device, space_id: &str, user_id: i64) -> (Value, String) {
    let invite = create_invite(owner, space_id).await;
    let (invite_id, link) = (s(&invite["id"]), s(&invite["link"]));
    assert!(invite["qr"]["rows"].as_array().is_some_and(|rows| !rows.is_empty()));
    let preview = guest.post("/spaces/joins/preview", json!({"link": link})).await;
    assert_eq!((&preview["can_join"], &preview["reason"]), (&json!(true), &Value::Null));
    let join = guest.post("/spaces/joins", json!({"link": link})).await;
    assert_eq!(join["state"], "waiting_approval", "{join}");
    assert!(listed(guest, space_id).await.is_none(), "nobody approved yet");

    let asked = settle_until(
        &[owner],
        async || {
            let invites = items(&owner.get(&format!("/spaces/{space_id}/invites")).await);
            invites.into_iter().find(|invite| {
                invite["id"] == invite_id.as_str() && invite["requests"].as_array().is_some_and(|all| !all.is_empty())
            })
        },
        "the join request",
    )
    .await;
    assert_eq!(asked["requests"][0]["user_id"], user_id, "{}", asked["requests"]);
    assert_eq!(listed(owner, space_id).await.unwrap()["pending_requests"], 1);
    let waiting = attention(owner, "space_join_request").await;
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0]["params"]["user_id"], user_id);

    let shown = asked["introduced"]
        .as_array()
        .and_then(|keys| keys.iter().find(|keys| keys["user_id"] == user_id));
    let approved = owner
        .post(
            &format!("/spaces/{space_id}/invites/{invite_id}/approve"),
            json!({"user_id": user_id, "sign_pub": shown.map(|keys| keys["sign_pub"].clone()), "emojis_match": false}),
        )
        .await;
    assert_eq!(approved["approved"]["user_id"], user_id, "{}", approved["state"]);

    let path = format!("/spaces/joins/{}", s(&join["id"]));
    let done = settle_until(
        &[owner, guest],
        async || {
            let join = guest.get(&path).await;
            let state = s(&join["state"]);
            assert!(
                !["rejected", "expired", "cancelled", "failed"].contains(&state.as_str()),
                "{join}"
            );
            (state == "completed" && member_ids(owner, space_id).await.contains(&user_id)).then_some(join)
        },
        &format!("{} in the space", guest.name),
    )
    .await;
    wait_for_active_space(guest, space_id).await;
    (done, link)
}

/// Uploads a file to `space_id` and waits until its original is in the space's channel. Returns the asset id.
pub async fn upload_to_space(device: &Device, space_id: &str, filename: &str, content: &[u8], mime: &str) -> String {
    let asset_id = add_to_space(device, space_id, filename, content, mime).await;
    wait_for_remote_upload(device, &asset_id, 60.0).await;
    asset_id
}

/// [`upload_to_space`] without the wait: only this device has the file.
pub async fn add_to_space(device: &Device, space_id: &str, filename: &str, content: &[u8], mime: &str) -> String {
    let part = reqwest::multipart::Part::bytes(content.to_vec())
        .file_name(filename.to_string())
        .mime_str(mime)
        .unwrap();
    let form = reqwest::multipart::Form::new()
        .text("space_id", space_id.to_string())
        .part("file", part);
    let builder = device.rb(Method::POST, "/assets/upload").multipart(form);
    let asset = device.send("POST /assets/upload", builder, &[200]).await.json();
    assert_eq!(asset["space_id"], space_id, "{asset}");
    s(&asset["id"])
}

/// Starts a transfer of one file, waits for its end and returns it with the id of the copy.
pub async fn transfer(device: &Device, asset_id: &str, target: &str, mode: &str) -> (Value, String) {
    let body = json!({"asset_ids": [asset_id], "target_space_id": target, "mode": mode});
    let started = device
        .request(Method::POST, "/spaces/transfer", Some(body), &[202])
        .await
        .json();
    assert_eq!(started["accepted"], 1);
    let id = s(&started["transfer_id"]);
    let ended = settle_until(
        &[],
        async || {
            let transfer = device.get(&format!("/spaces/transfers/{id}")).await;
            (transfer["state"] != "running").then_some(transfer)
        },
        &format!("the {mode} to {target}"),
    )
    .await;
    assert_eq!(
        (&ended["state"], &ended["done"]),
        (&json!("completed"), &json!(1)),
        "{ended}"
    );
    let sql = format!("SELECT copy_asset_id FROM space_transfer_items WHERE transfer_id = '{id}'");
    (ended, query(device, &sql).remove(0))
}

/// Whether `device` has the file and it is not in the trash.
pub fn is_live(device: &Device, asset_id: &str) -> bool {
    let sql = format!("SELECT id FROM assets WHERE id = '{asset_id}' AND deleted_at IS NULL");
    query(device, &sql) == [asset_id]
}

/// The space and the size of the originals of an asset in Telegram.
pub fn telegram_originals(device: &Device, asset_id: &str) -> Vec<String> {
    let sql = format!(
        "SELECT space_id || ' ' || size_bytes FROM blob_refs \
         WHERE asset_id = '{asset_id}' AND kind = 'original' AND backend = 'telegram'"
    );
    query(device, &sql)
}

/// Waits until `space_id` ended on `device` and nothing of it is left there; returns how it ended.
///
/// A device that is refused by both channels only believes it after ten minutes: the refusals it has written down are
/// aged here, and the next one decides.
pub async fn wait_for_end(device: &Device, space_id: &str) -> String {
    settle_until(
        &[device],
        async || {
            age_refusals(device, space_id);
            let state = s(&listed(device, space_id).await.expect("an ended space stays listed")["state"]);
            (["left", "removed", "closed"].contains(&state.as_str()) && leftovers(device, space_id).await.is_empty())
                .then_some(state)
        },
        &format!("the end of the space on {}", device.name),
    )
    .await
}

fn age_refusals(device: &Device, space_id: &str) {
    let held = state_value(device, space_id, "space.access_failures");
    if held.is_none() {
        return;
    }
    let before = |minutes: i64| (Utc::now() - Duration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Micros, true);
    let aged = json!({"count": 3, "first_at": before(20), "last_at": before(2)}).to_string();
    execute(
        device,
        &format!(
            "UPDATE space_sync_state SET value = '{aged}' \
             WHERE space_id = '{space_id}' AND key = 'space.access_failures'"
        ),
    );
}

// What a device stores ----------------------------------------------------------------------------

fn catalog(device: &Device) -> Database {
    create_session_factory(&sqlite_url(device.data_dir().join("db").join("bento.sqlite3"))).unwrap()
}

fn execute(device: &Device, sql: &str) {
    catalog(device)
        .with_conn(|conn| {
            conn.execute_batch(sql)?;
            Ok(())
        })
        .unwrap();
}

/// The first column of every row, as text (`NULL` is left out).
pub fn query(device: &Device, sql: &str) -> Vec<String> {
    catalog(device)
        .with_conn(|conn| {
            let mut statement = conn.prepare(sql)?;
            let rows = statement.query_map([], |row| row.get::<_, Option<String>>(0))?;
            let rows = rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)?;
            Ok(rows.into_iter().flatten().collect())
        })
        .unwrap()
}

pub fn state_value(device: &Device, space_id: &str, key: &str) -> Option<String> {
    let sql = format!("SELECT value FROM space_sync_state WHERE space_id = '{space_id}' AND key = '{key}'");
    query(device, &sql).into_iter().next()
}

/// Who `device` believes added an asset, by the name the space knows them by.
pub async fn added_by(device: &Device, space_id: &str, asset_id: &str) -> String {
    let sql = format!("SELECT CAST(added_by_user_id AS TEXT) FROM assets WHERE id = '{asset_id}'");
    let user_id = query(device, &sql).into_iter().next();
    let user_id = user_id.unwrap_or_else(|| panic!("{asset_id} has no author on {}", device.name));
    s(&member(device, space_id, user_id.parse().unwrap()).await["name"])
}

fn settings(device: &Device) -> Settings {
    Settings {
        data_dir: device.data_dir().display().to_string(),
        storage_backend: "fake".into(),
        fake_telegram_dir: device.cloud_dir.display().to_string(),
        ..Settings::default()
    }
}

/// Everything about `space_id` in the catalog and the key store of `device`, but what an ended space keeps until it is
/// dismissed (its row, its joins, the clean-up job).
pub async fn leftovers(device: &Device, space_id: &str) -> Vec<String> {
    let tables = query(
        device,
        "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c \
         WHERE m.type = 'table' AND c.name = 'space_id' AND m.name NOT IN ('spaces', 'space_joins', 'jobs')",
    );
    let mut found = Vec::new();
    for table in tables {
        let sql = format!("SELECT CAST(count(*) AS TEXT) FROM {table} WHERE space_id = '{space_id}'");
        let rows = query(device, &sql);
        if rows != ["0"] {
            found.push(format!("{table}: {rows:?}"));
        }
    }
    let store = wiring::key_store(&settings(device)).unwrap();
    for name in [keyring_store_name(space_id), member_store_name(space_id)] {
        if store.get(&name).await.unwrap().is_some() {
            found.push(name.replace(&key_store_id(space_id), "<space>"));
        }
    }
    found
}

// What a hostile client would do ------------------------------------------------------------------

/// The keys a device holds of a space.
pub struct SpaceKeys {
    pub keyring: VaultKeyring,
    pub member: MemberKeys,
}

pub async fn space_keys(device: &Device, space_id: &str) -> SpaceKeys {
    let store = wiring::key_store(&settings(device)).unwrap();
    let mut held = Vec::new();
    for name in [keyring_store_name(space_id), member_store_name(space_id)] {
        let bytes = store.get(&name).await.unwrap().expect("keys of the space");
        held.push(serde_json::from_slice::<Value>(&bytes).unwrap());
    }
    SpaceKeys {
        keyring: keyring_from_json(&held[0]).unwrap(),
        member: MemberKeys::from_json(&held[1]).unwrap(),
    }
}

pub fn space_layout(device: &Device, space_id: &str) -> VaultLayout {
    let channel = |column: &str| -> i64 {
        let sql = format!("SELECT CAST({column} AS TEXT) FROM spaces WHERE id = '{space_id}'");
        query(device, &sql)[0].parse().unwrap()
    };
    VaultLayout {
        vault_id: space_id.to_string(),
        files_channel_id: channel("files_channel_id"),
        sync_channel_id: channel("sync_channel_id"),
        inbox_channel_id: 0,
    }
}

/// Another Telegram client of an account, without Bento around it.
pub async fn bare_telegram(world: &World, user_id: i64) -> TelegramRuntime {
    let runtime = create_fake_telegram_runtime(
        world.cloud_dir(),
        Arc::new(InMemoryKeyStore::default()),
        FakeTelegramRuntimeOptions {
            options: Some(FakeTelegramOptions {
                account: user_id.to_string(),
                ..FakeTelegramOptions::default()
            }),
            ..Default::default()
        },
    );
    let phone = format!("+57 300 000 000{}", user_id % 10);
    runtime.account.start_phone_login(&phone).await.unwrap();
    let status = runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert!(status.authorized());
    runtime
}

pub fn operation(device_id: &str, kind: SyncOpKind, asset_id: &str, fields: Value) -> SyncOperation {
    SyncOperation {
        op_id: uuid::Uuid::new_v4().to_string(),
        hlc: format!("{:016}-000000-{device_id}", Utc::now().timestamp_millis()),
        device_id: device_id.to_string(),
        entity: SyncEntity::Asset,
        entity_id: asset_id.to_string(),
        kind,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

/// The synced fields of a new asset.
pub fn asset_fields(filename: &str) -> Value {
    json!({
        "kind": "image",
        "mode": "photos",
        "folder_id": null,
        "filename": filename,
        "original_filename": filename,
        "mime_type": "image/jpeg",
        "size_bytes": 10,
        "sha256": "a".repeat(64),
        "favorite": false,
        "created_at": Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true),
        "deleted_at": null,
    })
}

/// Posts a batch signed as `(user_id, keys)` with the Telegram account of `poster`; returns its message id.
pub async fn post_batch(
    poster: &TelegramRuntime,
    layout: &VaultLayout,
    user_id: i64,
    keys: &SpaceKeys,
    operation: SyncOperation,
) -> i64 {
    let batch = SyncBatch {
        batch_id: uuid::Uuid::new_v4().to_string(),
        device_id: operation.device_id.clone(),
        ops: vec![operation],
    };
    let envelope = SpaceCrypto::default()
        .seal_signed_json(
            &keys.keyring,
            SealPurpose::Sync,
            &Value::Object(batch.to_dict()),
            layout.vault_id.as_bytes(),
            &layout.vault_id,
            user_id,
            &keys.member,
        )
        .unwrap();
    poster
        .transport
        .post_sync_document(layout, SyncMessageKind::Batch, &envelope)
        .await
        .unwrap()
        .message_id
}

/// Waits until `device` passed over the message `message_id`, and says why.
pub async fn wait_for_skipped(device: &Device, space_id: &str, message_id: i64) -> String {
    settle_until(
        &[],
        async || {
            let skipped: Value = serde_json::from_str(&state_value(device, space_id, "last_skipped")?).unwrap();
            (skipped["message_id"] == message_id).then(|| s(&skipped["reason"]))
        },
        &format!("the forged batch on {}", device.name),
    )
    .await
}

/// How many batches after `after` in the space's Sync channel `keys` open, and how many there are.
pub async fn readable_batches(
    reader: &TelegramRuntime,
    layout: &VaultLayout,
    keyring: &VaultKeyring,
    after: i64,
) -> (usize, usize) {
    let messages = reader.transport.list_sync_messages(layout, after, 100).await.unwrap();
    let batches: Vec<i64> = messages
        .iter()
        .filter(|message| message.kind == SyncMessageKind::Batch)
        .map(|message| message.message_id)
        .collect();
    let mut readable = 0;
    for message_id in &batches {
        let envelope = reader
            .transport
            .download_sync_document(layout, *message_id, None)
            .await
            .unwrap();
        let opened = SpaceCrypto::default().open_signed_json(
            keyring,
            SealPurpose::Sync,
            &envelope,
            layout.vault_id.as_bytes(),
            None,
        );
        readable += usize::from(opened.is_ok());
    }
    (readable, batches.len())
}

/// The newest message of the space's Sync channel.
pub async fn last_sync_message(reader: &TelegramRuntime, layout: &VaultLayout) -> i64 {
    let mut after = 0;
    loop {
        let messages = reader.transport.list_sync_messages(layout, after, 100).await.unwrap();
        match messages.iter().map(|message| message.message_id).max() {
            Some(newest) if newest > after => after = newest,
            _ => return after,
        }
    }
}

/// No log of `devices` holds any of `links` or what they carry.
pub fn assert_not_logged(devices: &[&Device], links: &[String]) {
    for device in devices {
        let log = device.log_tail(usize::MAX);
        for link in links {
            let secret = link.rsplit("d=").next().unwrap();
            assert!(secret.len() > 40);
            assert!(
                !log.contains(secret),
                "an invitation link is in the log of {}",
                device.name
            );
        }
    }
}
