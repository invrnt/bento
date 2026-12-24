//! People with shared spaces: each has an app and a data directory, and they share one fake cloud.
//!
//! No worker runs here: [`Person::cycle`] does what the supervisor and the sync loop of each space would.

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::fake_telegram::FAKE_LOGIN_CODE;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::sync::{SQLiteSyncAdapters, SQLiteSyncAdaptersOptions};
use bento_application::spaces::space_vault::SpaceVaultSession;
use bento_application::sync::engine::{SyncEngine, SyncEngineDeps, SyncEngineOptions, SyncPolicy};
use bento_domain::errors::DomainError;
use bento_domain::space_invites::InviteLink;
use bento_domain::space_membership::{keyring_store_name, member_store_name};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind};
use bento_domain::sync_codec::b64url_encode;
use bento_infrastructure::mtproto::wiring;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::spaces::{SpacesRuntime, get_shared_spaces};
use bento_ports::repositories::ClockPort;
use bento_ports::vault::{VaultContext, VaultSessionPort};

use super::{App, Part, Resp, fake_settings, items};

pub const ANA: i64 = 777000001;
pub const CARLOS: i64 = 777000002;
pub const BETO: i64 = 777000003;
pub const SITE: &str = "https://bento.example";

pub struct Person {
    pub app: App,
    /// Path and body of every answer.
    pub answers: Mutex<Vec<(String, String)>>,
}

impl Person {
    /// `<root>/<name>` on the cloud `<root>/cloud`, signed out.
    pub fn new(root: &Path, name: &str) -> Self {
        let settings = Settings {
            spaces_enabled: true,
            public_site_url: SITE.to_string(),
            ..fake_settings(&root.join(name), &root.join("cloud"))
        };
        super::migrate(&settings);
        Self {
            app: App::new(settings),
            answers: Mutex::new(Vec::new()),
        }
    }

    pub async fn sign_in(root: &Path, name: &str, user_id: i64) -> Self {
        let person = Self::new(root, name);
        let phone = format!("+57 300 000 000{}", user_id % 10);
        person
            .post("/account/login/phone", json!({"phone": phone}))
            .await
            .expect(200);
        let status = person
            .post("/account/login/code", json!({"code": FAKE_LOGIN_CODE}))
            .await
            .expect(200);
        assert_eq!(status["account"]["user_id"], user_id);
        person
    }

    /// Signed in with a vault of their own that this device syncs with; also returns its recovery code.
    pub async fn with_vault(root: &Path, name: &str, user_id: i64) -> (Self, String) {
        let person = Self::sign_in(root, name, user_id).await;
        let created = person.request("POST", "/vault", None).await.expect(200);
        let recovery_code = created["recovery_code"].as_str().unwrap().to_string();
        person.attach().await;
        (person, recovery_code)
    }

    /// What the personal sync loop does as soon as it sees the vault. It sends nothing.
    pub async fn attach(&self) {
        let (engine, context) = self.engine(PERSONAL_SPACE_ID).await.unwrap();
        engine.prepare(context).await.unwrap();
    }

    pub async fn request(&self, method: &str, path: &str, body: Option<Value>) -> Resp {
        let answer = self.app.request(method, &format!("/api{path}"), body).await;
        let text = String::from_utf8_lossy(&answer.body).into_owned();
        self.answers.lock().unwrap().push((path.to_string(), text));
        answer
    }

    pub async fn get(&self, path: &str) -> Resp {
        self.request("GET", path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Resp {
        self.request("POST", path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Resp {
        self.request("PATCH", path, Some(body)).await
    }

    pub fn runtime(&self) -> Arc<SpacesRuntime> {
        get_shared_spaces(&self.app.settings)
            .unwrap()
            .expect("shared spaces are on")
    }

    pub async fn sync_space(&self, space_id: &str) -> Result<(), DomainError> {
        let (engine, context) = self.engine(space_id).await?;
        engine.sync_once(context, true).await.map(|_| ())
    }

    pub async fn engine(&self, space_id: &str) -> Result<(SyncEngine, VaultContext), DomainError> {
        let settings = &self.app.settings;
        let runtime = self.runtime();
        let vault = Arc::new(SpaceVaultSession::new(
            runtime.sessions.clone(),
            wiring::vault_session(settings),
            space_id.to_string(),
        ));
        let context = vault.require().await?;
        let options = SyncEngineOptions {
            shared: Some(runtime.shared_sync()),
            ..SyncEngineOptions::default()
        };
        Ok((sync_engine(settings, space_id, vault, options)?, context))
    }

    /// Whether something is still under way.
    pub async fn cycle(&self) -> bool {
        let runtime = self.runtime();
        runtime.spaces.reconcile().await.unwrap();
        for space in runtime.sessions.spaces().await.unwrap() {
            if space.kind == SpaceKind::Shared {
                // Out of the space, Telegram refuses it.
                let _ = self.sync_space(&space.space_id).await;
            }
        }
        let pending = runtime.spaces.reconcile().await.unwrap().pending;
        assert!(
            runtime.spaces.purge_ended().await.unwrap(),
            "an ended space is cleaned up"
        );
        pending
    }

    pub async fn create_space(&self, name: &str) -> String {
        let space = self
            .post("/spaces", json!({"name": name, "color": "green"}))
            .await
            .expect(200);
        settle(&[self]).await;
        space["id"].as_str().unwrap().to_string()
    }

    pub async fn invite(&self, space_id: &str) -> Value {
        self.request("POST", &format!("/spaces/{space_id}/invites"), None)
            .await
            .expect(200)
    }

    pub async fn invite_now(&self, space_id: &str, invite_id: &Value) -> Value {
        let invites = self.get(&format!("/spaces/{space_id}/invites")).await.expect(200);
        items(&invites)
            .into_iter()
            .find(|invite| invite["id"] == *invite_id)
            .expect("the invitation is listed")
    }

    pub async fn member(&self, space_id: &str, user_id: i64) -> Value {
        let path = format!("/spaces/{space_id}/members?include_former=true");
        items(&self.get(&path).await.expect(200))
            .into_iter()
            .find(|member| member["user_id"] == user_id)
            .expect("the member is listed")
    }

    pub async fn attention(&self, kind: &str) -> Vec<Value> {
        let activity = self.get("/activity").await.expect(200);
        let all = activity["attention"].as_array().cloned().unwrap_or_default();
        all.into_iter().filter(|item| item["kind"] == kind).collect()
    }

    /// Nothing but the organizer's invitation routes repeats a link, and nothing at all shows a key.
    pub async fn assert_no_secrets(&self, space_id: &str, links: &[&str]) {
        let store = wiring::key_store(&self.app.settings).unwrap();
        let mut hidden = Vec::new();
        for name in [keyring_store_name(space_id), member_store_name(space_id)] {
            let Some(bytes) = store.get(&name).await.unwrap() else {
                continue;
            };
            let text = String::from_utf8(bytes).unwrap().replace('"', " ");
            // Keys are 43 characters of base64url.
            hidden.extend(
                text.split_whitespace()
                    .filter(|word| word.len() >= 43)
                    .map(str::to_string),
            );
        }
        let secrets: Vec<String> = links
            .iter()
            .flat_map(|link| {
                let parsed = InviteLink::parse(link).unwrap();
                [
                    link.rsplit("d=").next().unwrap().to_string(),
                    b64url_encode(&parsed.secret),
                    parsed.sync_hash,
                    parsed.files_hash,
                ]
            })
            .collect();
        for (path, body) in self.answers.lock().unwrap().iter() {
            assert!(!hidden.iter().any(|key| body.contains(key)), "{path} shows a key");
            if !path.ends_with("/invites") {
                assert!(
                    !secrets.iter().any(|secret| body.contains(secret)),
                    "{path} shows a link"
                );
            }
        }
    }
}

/// An engine of `space_id` that never waits before it posts.
pub fn sync_engine(
    settings: &Settings,
    space_id: &str,
    vault: Arc<dyn VaultSessionPort>,
    options: SyncEngineOptions,
) -> Result<SyncEngine, DomainError> {
    let database = wiring::try_session_factory(settings)?;
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
    let adapters = sync_adapters(settings, space_id)?;
    Ok(SyncEngine::new(
        SyncEngineDeps {
            vault,
            transport: wiring::telegram_runtime(settings)?.expect("the fake").transport.clone(),
            crypto: wiring::vault_crypto(),
            outbox: adapters.outbox.clone(),
            state: adapters.state.clone(),
            applier: adapters.applier.clone(),
            snapshots: adapters.snapshots.clone(),
            hlc: adapters.hlc.clone(),
            holds: adapters.holds.clone(),
            publisher: adapters.publisher.clone(),
            devices: Arc::new(SQLiteDeviceRepository::new(database)),
            clock,
        },
        SyncEngineOptions {
            policy: SyncPolicy {
                post_interval_seconds: 0.0,
                ..SyncPolicy::default()
            },
            ..options
        },
    ))
}

pub fn sync_adapters(settings: &Settings, space_id: &str) -> Result<SQLiteSyncAdapters, DomainError> {
    Ok(SQLiteSyncAdapters::create(
        wiring::try_session_factory(settings)?,
        Arc::new(SystemClock),
        SQLiteSyncAdaptersOptions {
            space_id: space_id.to_string(),
            vector_dimensions: Some(settings.embedding_dimensions),
            ..Default::default()
        },
    ))
}

pub fn link_of(invite: &Value) -> String {
    invite["link"]
        .as_str()
        .expect("an open invitation has a link")
        .to_string()
}

/// `guest` asks to join and `owner` sees it. Returns the invitation and the join.
pub async fn ask(owner: &Person, guest: &Person, space_id: &str) -> (Value, Value) {
    let invite = owner.invite(space_id).await;
    let join = guest
        .post("/spaces/joins", json!({"link": link_of(&invite)}))
        .await
        .expect(200);
    owner.cycle().await;
    (invite, join)
}

/// The whole way of `guest` into the space.
pub async fn admit(owner: &Person, guest: &Person, space_id: &str, user_id: i64) -> String {
    let (invite, join) = ask(owner, guest, space_id).await;
    let path = format!("/spaces/{space_id}/invites/{}/approve", invite["id"].as_str().unwrap());
    owner
        .post(
            &path,
            json!({"user_id": user_id, "sign_pub": null, "emojis_match": false}),
        )
        .await
        .expect(200);
    settle(&[owner, guest]).await;
    let join = guest
        .get(&format!("/spaces/joins/{}", join["id"].as_str().unwrap()))
        .await
        .expect(200);
    assert_eq!(join["state"], "completed", "{join}");
    link_of(&invite)
}

/// Cycles of everyone in turn until nothing is under way (at least three: what one posts reaches the others and comes
/// back).
pub async fn settle(people: &[&Person]) {
    for round in 0..16 {
        let mut pending = false;
        for person in people {
            pending |= person.cycle().await;
        }
        if round >= 2 && !pending {
            return;
        }
    }
}

pub async fn upload(app: &App, space_id: &str, name: &str, content: &[u8]) -> Resp {
    app.call("POST", "/api/assets/upload")
        .multipart(&[
            Part::text("space_id", space_id),
            Part::file("file", name, "text/plain", content),
        ])
        .send()
        .await
}
