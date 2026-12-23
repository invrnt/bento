//! `/api/spaces`: shared spaces, members, invitations and joins (`docs/api/shared-spaces-contract.md` §§ 1, 4-6, 12).
//!
//! No worker runs here: [`Person::cycle`] does what the supervisor and the sync loop of each space would. Several
//! people share one fake cloud, each with an app and a data directory of their own.

mod common;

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
use common::{App, Part, Resp, exec_sql, fake_settings, items, keys, serial};

const ANA: i64 = 777000001;
const CARLOS: i64 = 777000002;
const SITE: &str = "https://bento.example";

struct Person {
    app: App,
    /// Path and body of every answer.
    answers: Mutex<Vec<(String, String)>>,
}

impl Person {
    /// `<root>/<name>` on the cloud `<root>/cloud`, signed out.
    fn new(root: &Path, name: &str) -> Self {
        let settings = Settings {
            spaces_enabled: true,
            public_site_url: SITE.to_string(),
            ..fake_settings(&root.join(name), &root.join("cloud"))
        };
        common::migrate(&settings);
        Self {
            app: App::new(settings),
            answers: Mutex::new(Vec::new()),
        }
    }

    async fn sign_in(root: &Path, name: &str, user_id: i64) -> Self {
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
    async fn with_vault(root: &Path, name: &str, user_id: i64) -> (Self, String) {
        let person = Self::sign_in(root, name, user_id).await;
        let created = person.request("POST", "/vault", None).await.expect(200);
        let recovery_code = created["recovery_code"].as_str().unwrap().to_string();
        person.attach().await;
        (person, recovery_code)
    }

    /// What the personal sync loop does as soon as it sees the vault. It sends nothing.
    async fn attach(&self) {
        let (engine, context) = self.engine(PERSONAL_SPACE_ID).await.unwrap();
        engine.prepare(context).await.unwrap();
    }

    async fn request(&self, method: &str, path: &str, body: Option<Value>) -> Resp {
        let answer = self.app.request(method, &format!("/api{path}"), body).await;
        let text = String::from_utf8_lossy(&answer.body).into_owned();
        self.answers.lock().unwrap().push((path.to_string(), text));
        answer
    }

    async fn get(&self, path: &str) -> Resp {
        self.request("GET", path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> Resp {
        self.request("POST", path, Some(body)).await
    }

    async fn patch(&self, path: &str, body: Value) -> Resp {
        self.request("PATCH", path, Some(body)).await
    }

    fn runtime(&self) -> Arc<SpacesRuntime> {
        get_shared_spaces(&self.app.settings)
            .unwrap()
            .expect("shared spaces are on")
    }

    async fn sync_space(&self, space_id: &str) -> Result<(), DomainError> {
        let (engine, context) = self.engine(space_id).await?;
        engine.sync_once(context, true).await.map(|_| ())
    }

    async fn engine(&self, space_id: &str) -> Result<(SyncEngine, VaultContext), DomainError> {
        let settings = &self.app.settings;
        let runtime = self.runtime();
        let database = wiring::try_session_factory(settings)?;
        let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
        let vault = Arc::new(SpaceVaultSession::new(
            runtime.sessions.clone(),
            wiring::vault_session(settings),
            space_id.to_string(),
        ));
        let adapters = SQLiteSyncAdapters::create(
            database.clone(),
            clock.clone(),
            SQLiteSyncAdaptersOptions {
                space_id: space_id.to_string(),
                vector_dimensions: Some(settings.embedding_dimensions),
                ..Default::default()
            },
        );
        let context = vault.require().await?;
        let engine = SyncEngine::new(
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
                shared: Some(runtime.shared_sync()),
                ..SyncEngineOptions::default()
            },
        );
        Ok((engine, context))
    }

    /// Whether something is still under way.
    async fn cycle(&self) -> bool {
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

    async fn create_space(&self, name: &str) -> String {
        let space = self
            .post("/spaces", json!({"name": name, "color": "green"}))
            .await
            .expect(200);
        settle(&[self]).await;
        space["id"].as_str().unwrap().to_string()
    }

    async fn invite(&self, space_id: &str) -> Value {
        self.request("POST", &format!("/spaces/{space_id}/invites"), None)
            .await
            .expect(200)
    }

    async fn invite_now(&self, space_id: &str, invite_id: &Value) -> Value {
        let invites = self.get(&format!("/spaces/{space_id}/invites")).await.expect(200);
        items(&invites)
            .into_iter()
            .find(|invite| invite["id"] == *invite_id)
            .expect("the invitation is listed")
    }

    async fn member(&self, space_id: &str, user_id: i64) -> Value {
        let path = format!("/spaces/{space_id}/members?include_former=true");
        items(&self.get(&path).await.expect(200))
            .into_iter()
            .find(|member| member["user_id"] == user_id)
            .expect("the member is listed")
    }

    async fn attention(&self, kind: &str) -> Vec<Value> {
        let activity = self.get("/activity").await.expect(200);
        let all = activity["attention"].as_array().cloned().unwrap_or_default();
        all.into_iter().filter(|item| item["kind"] == kind).collect()
    }

    /// Nothing but the organizer's invitation routes repeats a link, and nothing at all shows a key.
    async fn assert_no_secrets(&self, space_id: &str, links: &[&str]) {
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

fn link_of(invite: &Value) -> String {
    invite["link"]
        .as_str()
        .expect("an open invitation has a link")
        .to_string()
}

/// `guest` asks to join and `owner` sees it. Returns the invitation and the join.
async fn ask(owner: &Person, guest: &Person, space_id: &str) -> (Value, Value) {
    let invite = owner.invite(space_id).await;
    let join = guest
        .post("/spaces/joins", json!({"link": link_of(&invite)}))
        .await
        .expect(200);
    owner.cycle().await;
    (invite, join)
}

/// The whole way of `guest` into the space.
async fn admit(owner: &Person, guest: &Person, space_id: &str, user_id: i64) -> String {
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
async fn settle(people: &[&Person]) {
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

// Flag off -------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn with_the_flag_off_only_the_personal_space_exists() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = common::vault_app(dir.path()).await;

    let listing = app.get("/api/spaces").await.expect(200);
    assert_eq!((&listing["limit"], &listing["can_create"]), (&json!(4), &json!(false)));
    let spaces = items(&listing);
    assert_eq!(spaces.len(), 1);
    let personal = &spaces[0];
    assert_eq!(
        (
            &personal["id"],
            &personal["kind"],
            &personal["role"],
            &personal["state"]
        ),
        (
            &json!("personal"),
            &json!("personal"),
            &json!("owner"),
            &json!("active")
        )
    );
    assert!(personal["name"].is_null() && personal["color"].is_null() && personal["owner"].is_null());

    let link = json!({"link": "bento://invite?v=1&d=abc"});
    for (method, path, body) in [
        ("POST", "/spaces", Some(json!({"name": "Familia", "color": "green"}))),
        ("GET", "/spaces/personal", None),
        ("PATCH", "/spaces/spc_a", Some(json!({"notify": false}))),
        ("DELETE", "/spaces/spc_a", Some(json!({"confirm_name": "Familia"}))),
        ("POST", "/spaces/spc_a/leave", None),
        ("POST", "/spaces/spc_a/dismiss", None),
        ("POST", "/spaces/spc_a/repair", None),
        ("GET", "/spaces/spc_a/members", None),
        ("DELETE", "/spaces/spc_a/members/7", None),
        ("GET", "/spaces/spc_a/members/7/avatar", None),
        (
            "POST",
            "/spaces/spc_a/members/7/verify",
            Some(json!({"verified": true})),
        ),
        ("GET", "/spaces/spc_a/invites", None),
        ("POST", "/spaces/spc_a/invites", None),
        ("DELETE", "/spaces/spc_a/invites/inv_a", None),
        (
            "POST",
            "/spaces/spc_a/invites/inv_a/approve",
            Some(json!({"user_id": 7})),
        ),
        (
            "POST",
            "/spaces/spc_a/invites/inv_a/reject",
            Some(json!({"user_id": 7})),
        ),
        ("POST", "/spaces/joins/preview", Some(link.clone())),
        ("POST", "/spaces/joins", Some(link)),
        ("GET", "/spaces/joins", None),
        ("GET", "/spaces/joins/join_a", None),
        ("DELETE", "/spaces/joins/join_a", None),
    ] {
        let answer = app.request(method, &format!("/api{path}"), body).await;
        assert_eq!(
            answer.error_code(),
            "spaces_disabled",
            "{method} {path}: {}",
            answer.text()
        );
        assert_eq!(answer.code(), 404, "{method} {path}");
    }
    // Whatever else is wrong with the request.
    let wrong = json!({"name": 1, "color": [], "notify": "x", "verified": "x", "user_id": "x", "link": 1});
    for (method, path) in [
        ("POST", "/spaces"),
        ("PATCH", "/spaces/spc_a"),
        ("DELETE", "/spaces/spc_a"),
        ("POST", "/spaces/spc_a/leave"),
        ("GET", "/spaces/spc_a/members?include_former=x"),
        ("POST", "/spaces/spc_a/members/7/verify"),
        ("POST", "/spaces/spc_a/invites/inv_a/approve"),
        ("POST", "/spaces/spc_a/invites/inv_a/reject"),
        ("POST", "/spaces/joins/preview"),
        ("POST", "/spaces/joins"),
    ] {
        for body in [Some(wrong.clone()), Some(json!([])), None] {
            app.request(method, &format!("/api{path}"), body)
                .await
                .expect_error(404, "spaces_disabled");
        }
    }

    let shared = format!("spc_{}", "a".repeat(22));
    upload(&app, &shared, "nota.txt", b"hola")
        .await
        .expect_error(404, "space_not_found");
    let status = app.get("/api/sync/status").await.expect(200);
    assert_eq!(status["spaces"].as_array().map(Vec::len), Some(1));
}

async fn upload(app: &App, space_id: &str, name: &str, content: &[u8]) -> Resp {
    app.call("POST", "/api/assets/upload")
        .multipart(&[
            Part::text("space_id", space_id),
            Part::file("file", name, "text/plain", content),
        ])
        .send()
        .await
}

// Spaces ---------------------------------------------------------------------------------------------------------

/// A vault is ready a moment before this device's sync is attached to it.
#[tokio::test]
async fn nothing_is_created_or_joined_until_the_personal_sync_is_attached() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let space = ana.create_space("Familia").await;
    let link = json!({"link": link_of(&ana.invite(&space).await)});
    let carlos = Person::sign_in(dir.path(), "carlos", CARLOS).await;
    let created = carlos.request("POST", "/vault", None).await.expect(200);
    assert_eq!(created["vault"]["state"], "ready");

    let chats = || std::fs::read_dir(dir.path().join("cloud/chats")).unwrap().count();
    let before = chats();
    let new = json!({"name": "Amigos", "color": "green"});
    assert_eq!(carlos.get("/spaces").await.expect(200)["can_create"], false);
    let preview = carlos.post("/spaces/joins/preview", link.clone()).await.expect(200);
    assert_eq!(
        (&preview["can_join"], &preview["reason"]),
        (&json!(false), &json!("vault_not_ready"))
    );
    for (path, body) in [("/spaces", &new), ("/spaces/joins", &link)] {
        carlos
            .post(path, body.clone())
            .await
            .expect_error(409, "vault_not_ready");
    }
    assert_eq!(chats(), before, "nothing was created in Telegram");
    assert_eq!(items(&carlos.get("/spaces").await.expect(200)).len(), 1);
    assert!(items(&carlos.get("/spaces/joins").await.expect(200)).is_empty());

    carlos.attach().await;
    assert_eq!(carlos.get("/spaces").await.expect(200)["can_create"], true);
    let preview = carlos.post("/spaces/joins/preview", link.clone()).await.expect(200);
    assert_eq!((&preview["can_join"], &preview["reason"]), (&json!(true), &Value::Null));
    let join = carlos.post("/spaces/joins", link).await.expect(200);
    assert_eq!(join["state"], "waiting_approval");
    carlos.post("/spaces", new).await.expect(200);
    assert_eq!(items(&carlos.get("/spaces").await.expect(200)).len(), 2);
}

#[tokio::test]
async fn spaces_are_created_changed_and_deleted_by_their_owner() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let stranger = Person::new(dir.path(), "stranger");
    let new = json!({"name": "Familia", "color": "green"});
    stranger
        .post("/spaces", new.clone())
        .await
        .expect_error(409, "vault_not_ready");

    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    for wrong in [
        json!({"name": "  ", "color": "green"}),
        json!({"name": "Familia", "color": "pink"}),
    ] {
        ana.post("/spaces", wrong).await.expect_error(400, "validation_failed");
    }
    ana.post("/spaces", json!({"name": "Familia"})).await.expect(422);

    let created = ana.post("/spaces", new).await;
    assert_eq!(created.header("cache-control").as_deref(), Some("no-store"));
    let created = created.expect(200);
    assert_eq!(
        keys(&created),
        [
            "bootstrap",
            "color",
            "created_at",
            "deleting",
            "ended_at",
            "error",
            "id",
            "joined_at",
            "kind",
            "leaving",
            "members_count",
            "name",
            "notify",
            "owner",
            "pending_removals",
            "pending_requests",
            "repairing",
            "role",
            "state",
            "usage",
        ]
    );
    let id = created["id"].as_str().unwrap().to_string();
    let path = format!("/spaces/{id}");
    settle(&[&ana]).await;
    let space = ana.get(&path).await.expect(200);
    assert_eq!(space["owner"], json!({"user_id": ANA, "name": "Ana Demo"}));
    assert_eq!(
        (
            &space["name"],
            &space["color"],
            &space["members_count"],
            &space["notify"]
        ),
        (&json!("Familia"), &json!("green"), &json!(1), &json!(true))
    );
    assert_eq!(space["usage"], json!({"files": 0, "bytes": 0}));
    assert_eq!(items(&ana.get("/spaces").await.expect(200)).len(), 2);
    let status = ana.get("/sync/status").await.expect(200);
    let synced: Vec<&Value> = status["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|space| &space["space_id"])
        .collect();
    assert_eq!(synced, [&json!("personal"), &json!(id)]);

    let renamed = ana
        .patch(&path, json!({"name": "La familia", "color": "shu", "notify": false}))
        .await
        .expect(200);
    assert_eq!(
        (&renamed["name"], &renamed["color"], &renamed["notify"]),
        (&json!("La familia"), &json!("shu"), &json!(false))
    );
    ana.cycle().await;
    ana.request("POST", &format!("{path}/repair"), None).await.expect(200);
    settle(&[&ana]).await;
    assert_eq!(ana.get(&path).await.expect(200)["repairing"], false);

    for missing in [
        "/spaces/spc_none",
        "/spaces/spc_none/members",
        "/spaces/spc_none/invites",
    ] {
        ana.get(missing).await.expect_error(404, "space_not_found");
    }
    ana.patch("/spaces/personal", json!({"name": "Mío"}))
        .await
        .expect_error(404, "space_not_found");
    ana.request("POST", &format!("{path}/leave"), None)
        .await
        .expect_error(409, "space_owner_cannot_leave");
    ana.request("POST", &format!("{path}/dismiss"), None)
        .await
        .expect_error(400, "validation_failed");
    ana.request("DELETE", &format!("{path}/members/{ANA}"), None)
        .await
        .expect_error(409, "space_owner_cannot_be_removed");
    for member in ["12", "someone"] {
        ana.request("DELETE", &format!("{path}/members/{member}"), None)
            .await
            .expect_error(404, "space_member_not_found");
    }

    for name in ["Dos", "Tres", "Cuatro"] {
        ana.create_space(name).await;
    }
    assert_eq!(ana.get("/spaces").await.expect(200)["can_create"], false);
    ana.post("/spaces", json!({"name": "Cinco", "color": "amber"}))
        .await
        .expect_error(409, "space_limit_reached");

    let wrong = ana
        .request("DELETE", &path, Some(json!({"confirm_name": "Familia"})))
        .await;
    wrong.expect_error(400, "space_confirm_mismatch");
    let deleted = ana
        .request("DELETE", &path, Some(json!({"confirm_name": " La familia "})))
        .await;
    assert_eq!(deleted.expect(200), json!({"deleted": true}));
    settle(&[&ana]).await;
    let ended = ana.get(&path).await.expect(200);
    assert_eq!(ended["state"], "closed");
    assert!(ended["ended_at"].is_string());
    let dismissed = ana.request("POST", &format!("{path}/dismiss"), None).await.expect(200);
    assert_eq!(dismissed, json!({"dismissed": true}));
    ana.get(&path).await.expect_error(404, "space_not_found");
}

// Members --------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn members_see_and_verify_each_other_and_only_the_owner_decides() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    let link = admit(&ana, &carlos, &space, CARLOS).await;
    let path = format!("/spaces/{space}");

    let mine = carlos.member(&space, CARLOS).await;
    assert!(mine["me"] == true && mine["safety_emojis"].is_null() && mine["role"] == "member");
    let members = items(&carlos.get(&format!("{path}/members")).await.expect(200));
    assert_eq!(
        members.iter().map(|member| &member["user_id"]).collect::<Vec<_>>(),
        [&json!(ANA), &json!(CARLOS)]
    );
    let shown = ana.member(&space, CARLOS).await;
    assert_eq!(
        (&shown["verified"], &shown["key_changed"]),
        (&json!(false), &json!(false))
    );
    assert!(!shown["safety_emojis"].as_array().unwrap().is_empty());
    assert_eq!(
        shown["safety_emojis"],
        carlos.member(&space, ANA).await["safety_emojis"]
    );

    let verify = format!("{path}/members/{CARLOS}/verify");
    ana.post(&verify, json!({"verified": true, "safety_emojis": ["🐙"]}))
        .await
        .expect_error(409, "space_request_changed");
    let marked = ana
        .post(
            &verify,
            json!({"verified": true, "safety_emojis": shown["safety_emojis"]}),
        )
        .await
        .expect(200);
    assert_eq!(marked["verified"], true);
    // A mark for another key says that the key changed, not that this one was compared.
    exec_sql(
        &ana.app.data_dir(),
        &format!("UPDATE space_members SET verified_fingerprint = 'other' WHERE user_id = {CARLOS}"),
    );
    let changed = ana.member(&space, CARLOS).await;
    assert_eq!(
        (&changed["verified"], &changed["key_changed"]),
        (&json!(false), &json!(true))
    );
    let notices = ana.attention("space_key_changed").await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    let cleared = ana.post(&verify, json!({"verified": false})).await.expect(200);
    assert_eq!(
        (&cleared["verified"], &cleared["key_changed"]),
        (&json!(false), &json!(false))
    );
    assert!(ana.attention("space_key_changed").await.is_empty());
    ana.post(&format!("{path}/members/{ANA}/verify"), json!({"verified": true}))
        .await
        .expect_error(400, "validation_failed");
    ana.post(&format!("{path}/members/12/verify"), json!({"verified": true}))
        .await
        .expect_error(404, "space_member_not_found");

    let photo = carlos.get(&format!("{path}/members/{ANA}/avatar")).await;
    match photo.code() {
        200 => assert_eq!(photo.header("content-type").as_deref(), Some("image/jpeg")),
        _ => {
            photo.expect_error(404, "avatar_not_found");
        }
    }
    carlos
        .get(&format!("{path}/members/12/avatar"))
        .await
        .expect_error(404, "space_member_not_found");

    for (method, route, body) in [
        ("PATCH", path.clone(), Some(json!({"name": "Mía"}))),
        ("DELETE", path.clone(), Some(json!({"confirm_name": "Familia"}))),
        ("POST", format!("{path}/repair"), None),
        ("GET", format!("{path}/invites"), None),
        ("POST", format!("{path}/invites"), None),
        ("DELETE", format!("{path}/members/{ANA}"), None),
    ] {
        let refused = carlos.request(method, &route, body).await;
        assert_eq!(refused.error_code(), "space_owner_required", "{method} {route}");
        assert_eq!(refused.code(), 403, "{method} {route}");
    }
    let quiet = carlos.patch(&path, json!({"notify": false})).await.expect(200);
    assert_eq!(quiet["notify"], false);
    let again = carlos
        .post("/spaces/joins/preview", json!({"link": link}))
        .await
        .expect(200);
    assert_eq!(
        (&again["already_member"], &again["can_join"]),
        (&json!(true), &json!(false))
    );
    carlos
        .post("/spaces/joins", json!({"link": link}))
        .await
        .expect_error(409, "space_already_member");

    // A removal is not done until the keys changed too (S35-R7).
    let removal = ana
        .request("DELETE", &format!("{path}/members/{CARLOS}"), None)
        .await
        .expect(200);
    assert_eq!(removal["telegram_removed"], true);
    assert_eq!(removal["member"]["user_id"], CARLOS);
    assert_eq!(ana.get(&path).await.expect(200)["pending_removals"], json!([CARLOS]));
    settle(&[&ana]).await;
    assert_eq!(ana.get(&path).await.expect(200)["pending_removals"], json!([]));
    assert!(ana.member(&space, CARLOS).await["removed_at"].is_string());
    let left = items(&ana.get(&format!("{path}/members")).await.expect(200));
    assert_eq!(left.len(), 1);
    ana.assert_no_secrets(&space, &[&link]).await;
    carlos.assert_no_secrets(&space, &[&link]).await;
}

#[tokio::test]
async fn only_the_owner_or_whoever_added_it_deletes_an_item_forever() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;

    let mut ids = Vec::new();
    for name in ["de-ana.txt", "de-carlos.txt"] {
        let asset = upload(&carlos.app, &space, name, name.as_bytes()).await.expect(200);
        assert_eq!(asset["space_id"], space.as_str());
        ids.push(asset["id"].as_str().unwrap().to_string());
    }
    // What the space's sync records of what others add.
    for (asset_id, user_id) in ids.iter().zip([ANA, CARLOS]) {
        exec_sql(
            &carlos.app.data_dir(),
            &format!("UPDATE assets SET added_by_user_id = {user_id} WHERE id = '{asset_id}'"),
        );
        carlos
            .request("DELETE", &format!("/assets/{asset_id}"), None)
            .await
            .expect(200);
    }
    carlos
        .post("/trash/purge", json!({"ids": [ids[0]]}))
        .await
        .expect_error(403, "space_purge_not_allowed");
    let bulk = carlos.post("/trash/purge", json!({"ids": ids})).await.expect(200);
    assert_eq!((&bulk["purged"], &bulk["kept"]), (&json!(1), &json!(1)), "{bulk}");
    let trash = items(&carlos.get("/trash").await.expect(200));
    assert_eq!(
        trash.iter().map(|item| &item["id"]).collect::<Vec<_>>(),
        [&json!(ids[0])]
    );
}

// Invitations ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_approval_is_bound_to_the_keys_that_were_shown() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;

    let invite = ana.invite(&space).await;
    assert_eq!((&invite["state"], &invite["space_id"]), (&json!("open"), &json!(space)));
    let link = link_of(&invite);
    assert!(link.starts_with("bento://invite?"));
    assert!(
        invite["web_link"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{SITE}/invite#"))
    );
    assert!(!invite["qr"]["rows"].as_array().unwrap().is_empty());
    assert_eq!((&invite["requests"], &invite["approved"]), (&json!([]), &Value::Null));

    let preview = carlos
        .post("/spaces/joins/preview", json!({"link": invite["web_link"]}))
        .await;
    assert_eq!(preview.header("cache-control").as_deref(), Some("no-store"));
    let preview = preview.expect(200);
    assert_eq!(preview["space"], json!({"name": "Familia", "color": "green"}));
    assert_eq!(preview["owner"], json!({"name": "Ana Demo"}));
    assert_eq!((&preview["can_join"], &preview["reason"]), (&json!(true), &Value::Null));
    let own = ana
        .post("/spaces/joins/preview", json!({"link": link}))
        .await
        .expect(200);
    assert_eq!((&own["can_join"], &own["reason"]), (&json!(false), &json!("own_space")));

    let join = carlos.post("/spaces/joins", json!({"link": link})).await;
    assert_eq!(join.header("cache-control").as_deref(), Some("no-store"));
    let join = join.expect(200);
    assert_eq!(join["state"], "waiting_approval");
    assert!(!join["safety_emojis"].as_array().unwrap().is_empty());
    assert!(join["error"].is_null());
    let join_path = format!("/spaces/joins/{}", join["id"].as_str().unwrap());
    assert_eq!(carlos.get(&join_path).await.expect(200), join);
    assert_eq!(items(&carlos.get("/spaces/joins").await.expect(200)), [join.clone()]);

    ana.cycle().await;
    let asked = ana.invite_now(&space, &invite["id"]).await;
    let request = &asked["requests"][0];
    assert_eq!(
        (&request["user_id"], &request["name"], &request["state"]),
        (&json!(CARLOS), &json!("Carlos Ruiz"), &json!("pending"))
    );
    assert_eq!(asked["introduced"], json!([]), "not in the channels yet");
    let notices = ana.attention("space_join_request").await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["params"]["name"], "Carlos Ruiz");

    let invite_path = format!("/spaces/{space}/invites/{}", invite["id"].as_str().unwrap());
    let approve = format!("{invite_path}/approve");
    let other_key = b64url_encode(&[7; 32]);
    ana.post(
        &approve,
        json!({"user_id": CARLOS, "sign_pub": other_key, "emojis_match": true}),
    )
    .await
    .expect_error(409, "space_request_changed");
    ana.post(&approve, json!({"user_id": CARLOS, "sign_pub": "not base64!"}))
        .await
        .expect_error(400, "validation_failed");
    ana.post(&approve, json!({"user_id": 12, "sign_pub": null}))
        .await
        .expect_error(404, "space_request_not_found");
    ana.post(
        &format!("/spaces/{space}/invites/inv_none/approve"),
        json!({"user_id": CARLOS}),
    )
    .await
    .expect_error(404, "space_request_not_found");
    let approved = ana
        .post(
            &approve,
            json!({"user_id": CARLOS, "sign_pub": null, "emojis_match": false}),
        )
        .await
        .expect(200);
    assert_eq!(approved["approved"], json!({"user_id": CARLOS, "name": "Carlos Ruiz"}));
    assert_eq!((&approved["link"], &approved["qr"]), (&Value::Null, &Value::Null));
    settle(&[&ana, &carlos]).await;

    assert_eq!(carlos.get(&join_path).await.expect(200)["state"], "completed");
    let joined = carlos.attention("space_joined").await;
    assert_eq!(joined.len(), 1, "{joined:?}");
    assert!(carlos.member(&space, CARLOS).await["me"] == true);
    let verified = ana.member(&space, CARLOS).await;
    assert_eq!(verified["verified"], false, "an approval is not a comparison");
    ana.request("DELETE", &invite_path, None)
        .await
        .expect_error(409, "space_invite_used");
    ana.assert_no_secrets(&space, &[&link]).await;
    carlos.assert_no_secrets(&space, &[&link]).await;
}

#[tokio::test]
async fn invitations_are_rejected_revoked_and_given_up() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;

    let (invite, join) = ask(&ana, &carlos, &space).await;
    let invite_path = format!("/spaces/{space}/invites/{}", invite["id"].as_str().unwrap());
    let person = json!({"user_id": CARLOS});
    ana.post(&format!("{invite_path}/reject"), json!({"user_id": 12}))
        .await
        .expect_error(404, "space_request_not_found");
    let rejected = ana
        .post(&format!("{invite_path}/reject"), person.clone())
        .await
        .expect(200);
    assert_eq!(rejected["requests"][0]["state"], "dismissed");
    ana.post(&format!("{invite_path}/approve"), person)
        .await
        .expect_error(404, "space_request_not_found");

    let join_path = format!("/spaces/joins/{}", join["id"].as_str().unwrap());
    let cancelled = carlos.request("DELETE", &join_path, None).await.expect(200);
    assert_eq!(cancelled["state"], "cancelled");
    for method in ["GET", "DELETE"] {
        carlos
            .request(method, "/spaces/joins/join_none", None)
            .await
            .expect_error(404, "space_not_found");
    }

    let second = ana.invite(&space).await;
    let second_path = format!("/spaces/{space}/invites/{}", second["id"].as_str().unwrap());
    let revoked = ana.request("DELETE", &second_path, None).await.expect(200);
    assert_eq!((&revoked["state"], &revoked["link"]), (&json!("revoked"), &Value::Null));
    carlos
        .post("/spaces/joins", json!({"link": link_of(&second)}))
        .await
        .expect_error(410, "space_invite_revoked");
    ana.post(&format!("{second_path}/approve"), json!({"user_id": CARLOS}))
        .await
        .expect_error(410, "space_invite_revoked");

    let mut old = InviteLink::parse(&link_of(&invite)).unwrap();
    old.expires_at -= chrono::Duration::days(30);
    let old = old.deep_link();
    let preview = carlos
        .post("/spaces/joins/preview", json!({"link": old}))
        .await
        .expect(200);
    assert_eq!(
        (&preview["can_join"], &preview["reason"]),
        (&json!(false), &json!("expired"))
    );
    carlos
        .post("/spaces/joins", json!({"link": old}))
        .await
        .expect_error(410, "space_invite_expired");

    let broken = "bento://invite?v=1&d=c2VjcmV0by1xdWUtbm8tc2UtcmVwaXRl";
    for route in ["/spaces/joins/preview", "/spaces/joins"] {
        carlos
            .post(route, json!({"link": broken}))
            .await
            .expect_error(400, "space_invite_invalid");
        for body in [
            json!(broken),
            json!([broken]),
            json!({"link": [broken]}),
            json!({"url": broken}),
        ] {
            carlos.post(route, body).await.expect(422);
        }
    }
    for (path, body) in carlos.answers.lock().unwrap().iter() {
        assert!(
            !body.contains("c2VjcmV0by1xdWUtbm8tc2UtcmVwaXRl"),
            "{path} repeats the link"
        );
    }
    carlos
        .assert_no_secrets(&space, &[&link_of(&invite), &link_of(&second), &old])
        .await;
}

#[tokio::test]
async fn a_readmission_needs_the_emojis_compared_and_verifies_nobody() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (lost, recovery_code) = Person::with_vault(dir.path(), "carlos-lost", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &lost, &space, CARLOS).await;
    drop(lost);

    // The lost device sent nothing of Carlos's personal space, so his recovery kit brings back his vault but not
    // this space.
    let carlos = Person::sign_in(dir.path(), "carlos", CARLOS).await;
    carlos
        .post("/vault/unlock", json!({"recovery_code": recovery_code}))
        .await
        .expect(200);
    carlos.attach().await;
    let (invite, join) = ask(&ana, &carlos, &space).await;
    settle(&[&carlos, &ana]).await;
    let asked = ana.invite_now(&space, &invite["id"]).await;
    let shown = asked["readmissions"][0].clone();
    assert_eq!(shown["user_id"], CARLOS, "{:?}", asked["readmissions"]);
    let join_path = format!("/spaces/joins/{}", join["id"].as_str().unwrap());
    assert_eq!(
        shown["safety_emojis"],
        carlos.get(&join_path).await.expect(200)["safety_emojis"]
    );

    let approve = format!("/spaces/{space}/invites/{}/approve", invite["id"].as_str().unwrap());
    for unconfirmed in [
        json!({"user_id": CARLOS, "sign_pub": shown["sign_pub"], "emojis_match": false}),
        json!({"user_id": CARLOS, "sign_pub": shown["sign_pub"]}),
        json!({"user_id": CARLOS, "sign_pub": null, "emojis_match": true}),
    ] {
        ana.post(&approve, unconfirmed)
            .await
            .expect_error(409, "space_readmission_unconfirmed");
    }
    let other_key = b64url_encode(&[7; 32]);
    ana.post(
        &approve,
        json!({"user_id": CARLOS, "sign_pub": other_key, "emojis_match": true}),
    )
    .await
    .expect_error(409, "space_request_changed");
    ana.post(
        &approve,
        json!({"user_id": CARLOS, "sign_pub": shown["sign_pub"], "emojis_match": true}),
    )
    .await
    .expect(200);
    settle(&[&ana, &carlos]).await;
    assert_eq!(carlos.get(&join_path).await.expect(200)["state"], "completed");
    assert_eq!(ana.member(&space, CARLOS).await["verified"], false);
}
