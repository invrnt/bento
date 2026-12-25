//! Journeys S10 and S13 of shared spaces (`docs/design/shared-spaces.md`) through the HTTP API: the engine that stops
//! between admitting someone and giving them the keys, and a 0.1.0 library that upgrades, with shared spaces on (the
//! default) and off.
//!
//! No worker runs: each pass is asked for, so nothing here waits. The rest of the journeys are listed in
//! `docs/testing/critical-journeys.md`.

mod common;

use std::path::Path;

use serde_json::{Value, json};
use tempfile::TempDir;

use bento_adapters::fake_telegram::cloud::FakeTelegramCloud;
use bento_domain::file_io::sha256_file;
use bento_infrastructure::settings::Settings;
use common::journeys::{restart, settle_devices, share};
use common::people::{ANA, CARLOS, Person, ask};
use common::{App, exec_sql, fake_settings, fresh_runtime, items, migrate, serial, upload_originals};

// S10 ------------------------------------------------------------------------------------------------------------

struct Admission {
    ana: Person,
    carlos: Person,
    space: String,
    invite: Value,
    join: Value,
    _dir: TempDir,
}

/// Ana lets Carlos in; his device introduced itself and hers has not looked since.
async fn admitted_and_waiting() -> Admission {
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    let (invite, join) = ask(&ana, &carlos, &space).await;
    let approve = format!("/spaces/{space}/invites/{}/approve", invite["id"].as_str().unwrap());
    let approved = ana
        .post(
            &approve,
            json!({"user_id": CARLOS, "sign_pub": null, "emojis_match": false}),
        )
        .await
        .expect(200);
    assert_eq!(approved["state"], "approved", "{approved}");
    carlos.pass().await;
    assert_eq!(ana.hellos(&space).await.len(), 1, "Carlos's device introduced itself");
    Admission {
        ana,
        carlos,
        space,
        invite,
        join,
        _dir: dir,
    }
}

impl Admission {
    async fn invite_state(&self) -> Value {
        let path = format!("/spaces/{}/invites/{}", self.space, self.invite["id"].as_str().unwrap());
        self.ana.get(&path).await.expect(200)["state"].clone()
    }

    async fn join_state(&self) -> Value {
        let path = format!("/spaces/joins/{}", self.join["id"].as_str().unwrap());
        self.carlos.get(&path).await.expect(200)["state"].clone()
    }

    async fn assert_no_keys_yet(&self) {
        assert!(
            self.ana.grants(&self.space).await.is_empty(),
            "nobody was given the keys"
        );
        assert_eq!(self.invite_state().await, "approved");
        assert_eq!(self.join_state().await, "joining");
        assert!(self.carlos.listed(&self.space).await.is_none());
    }

    /// Ana's engine starts again and finishes by itself what it had begun.
    async fn finishes_after_a_restart(mut self) {
        self.assert_no_keys_yet().await;
        restart(&mut [&mut self.ana, &mut self.carlos]);
        self.assert_no_keys_yet().await;
        // Carlos's device alone gets nowhere.
        self.carlos.pass().await;
        self.assert_no_keys_yet().await;

        settle_devices(&[&self.ana, &self.carlos]).await;
        assert_eq!(self.invite_state().await, "completed");
        assert_eq!(self.join_state().await, "completed");
        assert_eq!(self.ana.grants(&self.space).await.len(), 1, "the keys are given once");
        for person in [&self.ana, &self.carlos] {
            assert_eq!(person.listed(&self.space).await.unwrap()["state"], "active");
            assert_eq!(person.member_ids(&self.space).await, [ANA, CARLOS]);
        }
        assert_eq!(
            self.ana.member(&self.space, CARLOS).await["safety_emojis"],
            self.join["safety_emojis"],
            "the keys Carlos's device introduced"
        );

        let hers = share(&self.ana, &self.space, "receta.txt", b"arepas de Ana").await;
        let his = share(&self.carlos, &self.space, "cuentas.txt", b"cuentas de Carlos").await;
        settle_devices(&[&self.ana, &self.carlos]).await;
        assert_eq!(self.carlos.download(&hers).await, b"arepas de Ana");
        assert_eq!(self.ana.download(&his).await, b"cuentas de Carlos");
        assert_eq!(
            self.ana.library(&self.space).await,
            self.carlos.library(&self.space).await
        );
    }
}

#[tokio::test]
async fn s10_the_keys_arrive_when_the_engine_stopped_right_after_admitting() {
    let _serial = serial();
    let admission = admitted_and_waiting().await;
    assert_eq!(admission.ana.member_ids(&admission.space).await, [ANA]);
    admission.finishes_after_a_restart().await;
}

#[tokio::test]
async fn s10_the_keys_arrive_when_the_engine_stopped_with_the_member_written_down() {
    let _serial = serial();
    let admission = admitted_and_waiting().await;
    // The supervisor's tick read the hello; the member still has to reach the channel before the keys are given.
    admission.ana.runtime().spaces.reconcile().await.unwrap();
    assert_eq!(admission.ana.member_ids(&admission.space).await, [ANA, CARLOS]);
    admission.finishes_after_a_restart().await;
}

// S13 ------------------------------------------------------------------------------------------------------------

const DOCUMENT: &[u8] = b"contrato de arriendo";
const PHOTO: &[u8] = b"una foto de la playa";

/// The content-addressed file 0.1.0 kept of an original, with its key and hash.
fn old_blob(data_dir: &Path, content: &[u8]) -> (String, String) {
    let scratch = data_dir.join("scratch");
    std::fs::create_dir_all(data_dir).unwrap();
    std::fs::write(&scratch, content).unwrap();
    let sha256 = sha256_file(&scratch).unwrap();
    let key = format!("blobs/original/{}/{}/{sha256}", &sha256[..2], &sha256[2..4]);
    let path = data_dir.join("uploads").join(&key);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::rename(scratch, path).unwrap();
    (key, sha256)
}

/// A catalog as 0.1.0 left it: a file in a folder, a photo in an album and a file in the trash.
fn old_library(data_dir: &Path) {
    let schema =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../bento-adapters/tests/fixtures/alembic/0013_thumbnail_packs.sql");
    exec_sql(data_dir, &std::fs::read_to_string(schema).unwrap());
    let at = "2026-01-05 10:00:00.000000";
    let mut sql = format!(
        "INSERT INTO folders (id, name, created_at, updated_at) VALUES ('folder_casa', 'Casa', '{at}', '{at}');
         INSERT INTO albums (id, title, created_at, updated_at) VALUES ('album_playa', 'Playa', '{at}', '{at}');"
    );
    let files = [
        ("doc", "document", "drive", "contrato.txt", "text/plain", DOCUMENT),
        ("photo", "image", "photos", "playa.png", "image/png", PHOTO),
        (
            "old",
            "document",
            "drive",
            "borrador.txt",
            "text/plain",
            &b"borrador"[..],
        ),
    ];
    for (id, kind, mode, name, mime, content) in files {
        let (key, sha256) = old_blob(data_dir, content);
        let size = content.len();
        let folder = if id == "doc" { "'folder_casa'" } else { "NULL" };
        let taken = if id == "photo" {
            format!("'{at}', '2026-01-05T10:00:00.000000'")
        } else {
            "NULL, NULL".to_string()
        };
        let deleted_at = if id == "old" {
            format!("'{at}'")
        } else {
            "NULL".to_string()
        };
        sql.push_str(&format!(
            "INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256,
                                 taken_at, taken_local, processing_state, created_at, updated_at, deleted_at)
             VALUES ('asset_{id}', '{kind}', '{mode}', {folder}, '{name}', '{name}', '{mime}', {size}, '{sha256}',
                     {taken}, 'indexed', '{at}', '{at}', {deleted_at});
             INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at)
             VALUES ('local_original_{sha256}', 'asset_{id}', 'local', 'original', '{key}', {size}, '{sha256}',
                     '{at}');"
        ));
    }
    sql.push_str(&format!(
        "INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('album_playa', 'asset_photo', '{at}');"
    ));
    exec_sql(data_dir, &sql);
}

/// The answers of the routes that show the library.
async fn shown(app: &App) -> Vec<Value> {
    let mut answers = Vec::new();
    for path in [
        "/drive/items",
        "/drive/items?folder_id=folder_casa",
        "/photos/timeline",
        "/photos/albums",
        "/trash",
    ] {
        answers.push(app.get(&format!("/api{path}")).await.expect(200));
    }
    answers
}

async fn assert_the_library_is_whole(app: &App) {
    let answers = shown(app).await;
    let ids = |answer: &Value| -> Vec<String> {
        let items = items(answer);
        items
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(ids(&answers[0]).contains(&"folder_casa".to_string()), "{}", answers[0]);
    assert_eq!(ids(&answers[1]), ["asset_doc"]);
    assert!(answers[2].to_string().contains("asset_photo"), "{}", answers[2]);
    assert_eq!(items(&answers[3])[0]["id"], "album_playa");
    assert_eq!(items(&answers[3])[0]["asset_ids"], json!(["asset_photo"]));
    assert_eq!(ids(&answers[4]), ["asset_old"]);
    for (id, content) in [("asset_doc", DOCUMENT), ("asset_photo", PHOTO)] {
        let file = app.get(&format!("/api/assets/{id}/download")).await;
        assert_eq!((file.code(), &file.body[..]), (200, content), "{id}");
    }
}

/// With the flag off there is one space, no route of the others answers and nothing tells of them.
async fn assert_nothing_is_shared(app: &App) {
    let spaces = app.get("/api/spaces").await.expect(200);
    assert_eq!(
        (&spaces["enabled"], &spaces["can_create"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(items(&spaces).len(), 1);
    assert_eq!(items(&spaces)[0]["id"], "personal");
    app.post_json("/api/spaces", json!({"name": "Familia", "color": "green"}))
        .await
        .expect_error(404, "spaces_disabled");
    app.get("/api/spaces/joins").await.expect_error(404, "spaces_disabled");
    assert_no_space_notices(app).await;
    for answer in shown(app).await {
        assert!(!answer.to_string().contains("added_by"), "{answer}");
    }
}

async fn assert_no_space_notices(app: &App) {
    let activity = app.get("/api/activity").await.expect(200);
    let attention = activity["attention"].as_array().cloned().unwrap_or_default();
    assert!(
        !attention
            .iter()
            .any(|item| item["kind"].as_str().is_some_and(|kind| kind.starts_with("space_"))),
        "{attention:?}"
    );
}

/// With the flag on, who never made or joined a space has an offer to create one and nothing else.
async fn assert_only_the_offer_is_new(app: &App, can_create: bool) {
    let spaces = app.get("/api/spaces").await.expect(200);
    assert_eq!(
        (&spaces["enabled"], &spaces["can_create"]),
        (&json!(true), &json!(can_create))
    );
    assert_eq!(items(&spaces).len(), 1);
    assert_eq!(items(&spaces)[0]["id"], "personal");
    assert!(items(&app.get("/api/spaces/joins").await.expect(200)).is_empty());
    assert_no_space_notices(app).await;
    for answer in shown(app).await {
        assert!(!answer.to_string().contains("added_by"), "{answer}");
    }
}

/// Clocks and rows of anything but the personal space.
fn assert_only_personal_rows(ana: &Person) {
    assert_eq!(ana.query("SELECT id FROM spaces"), ["personal"]);
    let synced = "SELECT entity || ' ' || entity_id FROM sync_field_clocks \
                  WHERE space_id <> 'personal' OR entity IN ('member', 'space', 'space_membership', 'space_invite')";
    assert_eq!(ana.query(synced), Vec::<String>::new());
}

/// The titles of the channels Bento made for Ana.
fn channels(cloud: &Path) -> Vec<String> {
    let chats = FakeTelegramCloud::new(cloud).dialogs(Some(ANA)).unwrap();
    let mut titles: Vec<String> = chats
        .into_iter()
        .filter(|chat| chat.title.starts_with("Bento ·"))
        .map(|chat| chat.title)
        .collect();
    titles.sort();
    titles
}

#[tokio::test]
async fn s13_a_library_of_0_1_0_upgrades_intact_with_the_default() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let cloud = dir.path().join("cloud");
    let settings = fake_settings(&dir.path().join("data"), &cloud);
    assert!(settings.spaces_enabled, "on unless somebody turns it off");
    old_library(Path::new(&settings.data_dir));
    migrate(&settings);

    let app = App::new(settings.clone());
    assert_the_library_is_whole(&app).await;
    assert_only_the_offer_is_new(&app, false).await;

    common::sign_in(&app).await;
    common::create_vault(&app).await;
    let ana = Person {
        app,
        answers: Default::default(),
    };
    ana.sync_personal().await;
    upload_originals(&settings, &["asset_doc", "asset_photo"]).await;
    // What the worker does for shared spaces, too.
    ana.pass().await;
    ana.pass().await;
    assert_the_library_is_whole(&ana.app).await;
    assert_only_the_offer_is_new(&ana.app, true).await;
    assert_eq!(
        channels(&cloud),
        ["Bento · Archivos", "Bento · Bandeja", "Bento · Sync"]
    );
    assert_only_personal_rows(&ana);
}

#[tokio::test]
async fn s13_a_library_of_0_1_0_upgrades_and_shows_nothing_shared_with_the_flag_off() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let cloud = dir.path().join("cloud");
    let vault_channels = ["Bento · Archivos", "Bento · Bandeja", "Bento · Sync"];
    let settings = Settings {
        spaces_enabled: false,
        ..fake_settings(&dir.path().join("data"), &cloud)
    };
    old_library(Path::new(&settings.data_dir));
    migrate(&settings);

    let app = App::new(settings.clone());
    assert_the_library_is_whole(&app).await;
    assert_nothing_is_shared(&app).await;

    // It goes on to a vault like any other library, and Telegram gets that vault's channels only.
    common::sign_in(&app).await;
    common::create_vault(&app).await;
    let ana = Person {
        app,
        answers: Default::default(),
    };
    ana.sync_personal().await;
    upload_originals(&settings, &["asset_doc", "asset_photo"]).await;
    ana.sync_personal().await;
    assert_the_library_is_whole(&ana.app).await;
    assert_nothing_is_shared(&ana.app).await;
    assert_eq!(channels(&cloud), vault_channels);
    assert_only_personal_rows(&ana);

    // Turning it on changes nothing of the library, and a space starts empty.
    let before = shown(&ana.app).await;
    fresh_runtime();
    let ana = Person {
        app: App::new(Settings {
            spaces_enabled: true,
            ..settings
        }),
        answers: Default::default(),
    };
    assert_eq!(shown(&ana.app).await, before);
    ana.pass().await;
    let space = ana.create_space("Familia").await;
    assert!(ana.library(&space).await.is_empty());
    assert_the_library_is_whole(&ana.app).await;
    assert_eq!(channels(&cloud).len(), vault_channels.len() + 2);
}
