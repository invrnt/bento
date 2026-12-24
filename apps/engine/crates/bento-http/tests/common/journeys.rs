//! What the journeys of shared spaces need on top of [`super::people`]: a person's other devices, passes of the whole
//! worker (personal sync included), engines that restart, what each device shows of a space, and what only a hostile
//! client would post.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use chrono::{Duration, SecondsFormat, Utc};
use serde_json::{Map, Value, json};

use bento_adapters::db::engine::DbError;
use bento_adapters::security::space_crypto::SpaceCrypto;
use bento_application::sync::engine::SyncEngineOptions;
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{SIG_FIELD, document_signing_message};
use bento_domain::space_invites::{InviteLink, SpaceGrantDocument, SpaceHello, TAG_FIELD};
use bento_domain::space_membership::{MemberKeys, keyring_store_name, member_store_name};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind};
use bento_domain::sync::{SyncBatch, SyncEntity, SyncMessageKind, SyncOpKind, SyncOperation};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{LAST_SKIPPED, LOOP, SKIPPED_OPS, SPACE_SYNC_REQUESTED_AT};
use bento_domain::vault::canonical_json;
use bento_infrastructure::mtproto::wiring;
use bento_infrastructure::spaces::get_shared_spaces;
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{SecretEntitiesPort, SpaceContext};
use bento_ports::sync::SyncStateStorePort;
use bento_ports::telegram::VaultTransportPort;
use bento_ports::vault::VaultSessionPort;

use super::people::{Person, sync_adapters, sync_engine, upload};
use super::{App, catalog, exec_sql, fresh_runtime, items, upload_originals};

/// The device id a forged batch names when it is nobody's: every device judges it, the forger's own too.
pub const NO_DEVICE: &str = "dev_forged";

// Devices --------------------------------------------------------------------------------------------------------

/// One more device of the person of `first`, opened with their recovery code.
pub async fn another_device(root: &Path, name: &str, user_id: i64, first: &Person, recovery_code: &str) -> Person {
    first.pass().await;
    let device = Person::sign_in(root, name, user_id).await;
    device
        .post("/vault/unlock", json!({"recovery_code": recovery_code}))
        .await
        .expect(200);
    device.pass().await;
    device
}

/// The engine of everyone stops and starts again over what it stored: this process keeps no state of them.
pub fn restart(people: &mut [&mut Person]) {
    fresh_runtime();
    for person in people.iter_mut() {
        person.app = App::new(person.app.settings.clone());
    }
}

/// Passes of every device in turn until nothing is under way (at least three, as in [`super::people::settle`]).
pub async fn settle_devices(devices: &[&Person]) {
    for round in 0..16 {
        let mut pending = false;
        for device in devices {
            pending |= device.pass().await;
        }
        if round >= 2 && !pending {
            return;
        }
    }
}

/// Adds a text file to `space_id` with its original in Telegram; returns its id. The others see it after a pass.
pub async fn share(person: &Person, space_id: &str, name: &str, content: &[u8]) -> String {
    let asset = upload(&person.app, space_id, name, content).await.expect(200);
    let asset_id = asset["id"].as_str().unwrap().to_string();
    upload_originals(&person.app.settings, &[asset_id.as_str()]).await;
    asset_id
}

impl Person {
    pub async fn sync_personal(&self) {
        let settings = &self.app.settings;
        let vault: Arc<dyn VaultSessionPort> = wiring::vault_session(settings);
        let context = vault.require().await.unwrap();
        let secrets = get_shared_spaces(settings)
            .unwrap()
            .map(|runtime| -> Arc<dyn SecretEntitiesPort> { runtime.membership.clone() });
        let options = SyncEngineOptions {
            secrets,
            ..SyncEngineOptions::default()
        };
        let engine = sync_engine(settings, PERSONAL_SPACE_ID, vault, options).unwrap();
        engine.sync_once(context, true).await.unwrap();
    }

    fn state(&self, space_id: &str) -> Arc<dyn SyncStateStorePort> {
        sync_adapters(&self.app.settings, space_id).unwrap().state.clone()
    }

    async fn state_value(&self, space_id: &str, key: &str) -> Option<String> {
        self.state(space_id).get_value(key).await.unwrap()
    }

    /// Everything the worker of this device does in a while. Unlike [`Person::cycle`] it also syncs the personal space
    /// and leaves the outcome of each space's sync where the supervisor looks for it, so lost access is noticed.
    /// Returns whether something is still under way.
    pub async fn pass(&self) -> bool {
        self.sync_personal().await;
        let runtime = self.runtime();
        runtime.spaces.reconcile().await.unwrap();
        for space in runtime.sessions.spaces().await.unwrap() {
            if space.kind != SpaceKind::Shared {
                continue;
            }
            let state = self.state(&space.space_id);
            state.delete_value(SPACE_SYNC_REQUESTED_AT).await.unwrap();
            let failed = self.sync_space(&space.space_id).await.err();
            let error = failed.map(|error| json!({"code": error.code}));
            let report = json!({"state": "idle", "error": error}).to_string();
            state.set_value(LOOP, &report).await.unwrap();
        }
        let pending = runtime.spaces.reconcile().await.unwrap().pending;
        assert!(
            runtime.spaces.purge_ended().await.unwrap(),
            "an ended space is cleaned up"
        );
        pending
    }

    // What the person sees

    /// `space_id` as this device lists it.
    pub async fn listed(&self, space_id: &str) -> Option<Value> {
        let spaces = items(&self.get("/spaces").await.expect(200));
        spaces.into_iter().find(|space| space["id"] == space_id)
    }

    pub async fn member_ids(&self, space_id: &str) -> Vec<i64> {
        let members = self.get(&format!("/spaces/{space_id}/members")).await.expect(200);
        let mut ids: Vec<i64> = items(&members)
            .iter()
            .map(|member| member["user_id"].as_i64().unwrap())
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Everything Drive and the trash show of `space_id`: where, what, its name and who added it (or trashed it).
    pub async fn library(&self, space_id: &str) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut pending = vec![("/".to_string(), format!("/drive/items?limit=200&space={space_id}"))];
        while let Some((place, path)) = pending.pop() {
            for item in items(&self.get(&path).await.expect(200)) {
                let id = item["id"].as_str().unwrap();
                let is_folder = item["folder"].is_object();
                let author = &item[if is_folder { "folder" } else { "asset" }]["added_by"]["user_id"];
                found.insert(format!("{place} {id} {} {author}", item["name"]));
                if is_folder {
                    pending.push((format!("/{id}"), format!("/drive/items?limit=200&folder_id={id}")));
                }
            }
        }
        for item in items(
            &self
                .get(&format!("/trash?limit=200&space={space_id}"))
                .await
                .expect(200),
        ) {
            let id = item["id"].as_str().unwrap();
            let people = [&item["added_by"]["user_id"], &item["deleted_by"]["user_id"]];
            found.insert(format!("trash {id} {} {} {}", item["name"], people[0], people[1]));
        }
        found
    }

    pub async fn download(&self, asset_id: &str) -> Vec<u8> {
        let answer = self.get(&format!("/assets/{asset_id}/download")).await;
        assert_eq!(answer.code(), 200, "{}", answer.text());
        answer.body.to_vec()
    }

    // What the device stores

    /// The first column of every row, as text (`NULL` is left out).
    pub fn query(&self, sql: &str) -> Vec<String> {
        catalog(&self.app.data_dir())
            .with_conn(|conn| {
                let mut statement = conn.prepare(sql)?;
                let rows = statement.query_map([], |row| row.get::<_, Option<String>>(0))?;
                let rows = rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)?;
                Ok(rows.into_iter().flatten().collect())
            })
            .unwrap()
    }

    /// Both channels must refuse a device for ten minutes before it believes it is out: the refusals it wrote down so
    /// far are made that old. Nothing changes while there are none.
    pub fn age_refusals(&self, space_id: &str) {
        let before =
            |minutes: i64| (Utc::now() - Duration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Micros, true);
        let aged = json!({"count": 3, "first_at": before(20), "last_at": before(2)});
        exec_sql(
            &self.app.data_dir(),
            &format!(
                "UPDATE space_sync_state SET value = '{aged}' \
                 WHERE space_id = '{space_id}' AND key = 'space.access_failures'"
            ),
        );
    }

    /// Everything about `space_id` in the catalog and the key store but what an ended space keeps until it is
    /// dismissed (its row, its joins, the clean-up job).
    pub async fn leftovers(&self, space_id: &str) -> Vec<String> {
        let tables = self.query(
            "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c \
             WHERE m.type = 'table' AND c.name = 'space_id' AND m.name NOT IN ('spaces', 'space_joins', 'jobs')",
        );
        let mut found = Vec::new();
        for table in tables {
            let sql = format!("SELECT CAST(count(*) AS TEXT) FROM {table} WHERE space_id = '{space_id}'");
            let rows = self.query(&sql);
            if rows != ["0"] {
                found.push(format!("{table}: {rows:?}"));
            }
        }
        let store = wiring::key_store(&self.app.settings).unwrap();
        for (what, name) in [
            ("keyring", keyring_store_name(space_id)),
            ("member keys", member_store_name(space_id)),
        ] {
            if store.get(&name).await.unwrap().is_some() {
                found.push(what.to_string());
            }
        }
        found
    }

    /// Id and reason of the last message of the space's channel this device passed over.
    pub async fn last_skipped(&self, space_id: &str) -> Option<(i64, String)> {
        let skipped: Value = serde_json::from_str(&self.state_value(space_id, LAST_SKIPPED).await?).unwrap();
        Some((
            skipped["message_id"].as_i64().unwrap(),
            skipped["reason"].as_str().unwrap().to_string(),
        ))
    }

    /// Ops of accepted batches this device refused.
    pub async fn refused_ops(&self, space_id: &str) -> i64 {
        let count = self.state_value(space_id, SKIPPED_OPS).await;
        count.map_or(0, |count| count.parse().unwrap())
    }

    // What a hostile client would do

    pub async fn space_context(&self, space_id: &str) -> SpaceContext {
        self.runtime().sessions.require(space_id).await.unwrap()
    }

    fn transport(&self) -> Arc<dyn VaultTransportPort> {
        let runtime = wiring::telegram_runtime(&self.app.settings).unwrap();
        runtime.expect("the fake").transport.clone()
    }

    /// The keys this device holds of the space, for whoever steals them.
    pub async fn signer(&self, space_id: &str) -> Signer {
        let context = self.space_context(space_id).await;
        Signer {
            user_id: context.account.user_id,
            keyring: context.keyring.clone(),
            keys: context.member.expect("a member").keys(),
        }
    }

    /// Posts `ops` as `signer`, from this person's Telegram account. Returns the message id.
    pub async fn post_forged(&self, space_id: &str, signer: &Signer, ops: Vec<SyncOperation>) -> i64 {
        let batch = SyncBatch {
            batch_id: uuid::Uuid::new_v4().to_string(),
            device_id: ops[0].device_id.clone(),
            ops,
        };
        let envelope = SpaceCrypto::default()
            .seal_signed_json(
                &signer.keyring,
                SealPurpose::Sync,
                &Value::Object(batch.to_dict()),
                space_id.as_bytes(),
                space_id,
                signer.user_id,
                &signer.keys,
            )
            .unwrap();
        self.post_to_channel(space_id, SyncMessageKind::Batch, &envelope).await
    }

    pub async fn post_to_channel(&self, space_id: &str, kind: SyncMessageKind, payload: &[u8]) -> i64 {
        let layout = self.space_context(space_id).await.layout;
        let posted = self.transport().post_sync_document(&layout, kind, payload).await;
        posted.unwrap().message_id
    }

    /// The hellos and grants in the space's channel, as this member reads them.
    async fn invite_documents(&self, space_id: &str) -> Vec<Vec<u8>> {
        let layout = self.space_context(space_id).await.layout;
        let transport = self.transport();
        let mut found = Vec::new();
        for message in transport.list_sync_messages(&layout, 0, 1000).await.unwrap() {
            if message.kind == SyncMessageKind::Invite {
                let document = transport.download_sync_document(&layout, message.message_id, None);
                found.push(document.await.unwrap());
            }
        }
        found
    }

    pub async fn hellos(&self, space_id: &str) -> Vec<SpaceHello> {
        let documents = self.invite_documents(space_id).await;
        documents.iter().filter_map(|bytes| SpaceHello::parse(bytes)).collect()
    }

    pub async fn grants(&self, space_id: &str) -> Vec<SpaceGrantDocument> {
        let documents = self.invite_documents(space_id).await;
        documents
            .iter()
            .filter_map(|bytes| SpaceGrantDocument::parse(bytes))
            .collect()
    }
}

// Forging --------------------------------------------------------------------------------------------------------

/// Who a forged batch says it is from, and the keys it is sealed and signed with.
#[derive(Clone)]
pub struct Signer {
    pub user_id: i64,
    pub keyring: VaultKeyring,
    pub keys: MemberKeys,
}

pub fn operation(
    device_id: &str,
    entity: SyncEntity,
    entity_id: &str,
    kind: SyncOpKind,
    fields: Value,
) -> SyncOperation {
    SyncOperation {
        op_id: uuid::Uuid::new_v4().to_string(),
        hlc: format!("{:016}-000000-{device_id}", Utc::now().timestamp_millis()),
        device_id: device_id.to_string(),
        entity,
        entity_id: entity_id.to_string(),
        kind,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

/// The synced fields of a new file.
pub fn asset_fields(filename: &str) -> Value {
    json!({
        "kind": "document",
        "mode": "drive",
        "folder_id": null,
        "filename": filename,
        "original_filename": filename,
        "mime_type": "text/plain",
        "size_bytes": 10,
        "sha256": "a".repeat(64),
        "favorite": false,
        "created_at": Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true),
        "deleted_at": null,
    })
}

/// What a holder of `link` who claims to be `user_id` posts to introduce `keys`.
pub fn hello_as(link: &InviteLink, user_id: i64, name: &str, keys: &MemberKeys) -> Vec<u8> {
    let crypto = SpaceCrypto::default();
    let mut hello = SpaceHello::untagged_document(
        &link.space_id,
        &link.invite_id,
        user_id,
        name,
        None,
        keys.key_version,
        &crypto.sign_public_key(keys).unwrap(),
        &crypto.box_public_key(keys).unwrap(),
    );
    let message = SpaceHello::tag_message(&hello);
    let tag = crypto.invite_tag(&link.secret, &link.invite_id, &message).unwrap();
    hello.insert(TAG_FIELD.into(), Value::from(b64url_encode(&tag)));
    signed_document(hello, keys)
}

/// `hello` with `keys` in place of the ones it introduced, signed again. The tag stays: it needs the link's secret.
pub fn hello_with_other_keys(hello: &SpaceHello, keys: &MemberKeys) -> Vec<u8> {
    let crypto = SpaceCrypto::default();
    let mut document = hello.document.clone();
    let sign_pub = b64url_encode(&crypto.sign_public_key(keys).unwrap());
    let box_pub = b64url_encode(&crypto.box_public_key(keys).unwrap());
    document.insert("sign_pub".into(), Value::from(sign_pub));
    document.insert("box_pub".into(), Value::from(box_pub));
    signed_document(document, keys)
}

fn signed_document(mut document: Map<String, Value>, keys: &MemberKeys) -> Vec<u8> {
    let message = document_signing_message(&document);
    let signature = SpaceCrypto::default().sign(keys, &message).unwrap();
    document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
    canonical_json(&Value::Object(document))
}
