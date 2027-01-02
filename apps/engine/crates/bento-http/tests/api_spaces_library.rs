//! The library inside each space (`docs/api/shared-spaces-contract.md` § 3): listings, creating routes, duplicates,
//! usage, trash and attribution.
//!
//! [`SCOPED`] is every route that lists, searches or counts one space. A new one goes there with what it shows;
//! [`every_listing_route_is_classified`] fails until it does.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use chrono::NaiveDate;
use serde_json::{Value, json};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::repositories::assets::SQLiteAssetRepository;
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_domain::photo_layout::photo_folder_ids;
use bento_infrastructure::settings::Settings;
use bento_ports::repositories::AssetRepositoryPort;
use common::people::{ANA, CARLOS, Person, admit, settle};
use common::{App, Part, Resp, catalog, exec_sql, fresh_runtime, items, serial, upload_originals};

const PERSONAL: &str = "personal";
const NOTE: &[u8] = b"factura de la luz";

type Check = fn(&Value, &Seeded);

/// A route, what its answer for a space must show of it (keys of [`Seeded::ids`]; everything else it may leave out),
/// and what else must hold. `{key}` in the query is the first id of that kind.
struct Scoped {
    path: &'static str,
    query: &'static str,
    shows: &'static [&'static str],
    check: Check,
}

const fn scoped(path: &'static str, query: &'static str, shows: &'static [&'static str], check: Check) -> Scoped {
    Scoped {
        path,
        query,
        shows,
        check,
    }
}

const SCOPED: &[Scoped] = &[
    scoped("/drive/items", "", &["folder", "root"], anything),
    scoped(
        "/drive/items",
        "limit=200&sort=name",
        &["folder", "root"],
        |body, seeded| {
            let folder = items(body).into_iter().find(|item| item["id"] == seeded.id("folder"));
            assert_eq!(folder.expect("the folder")["item_count"], 1);
        },
    ),
    scoped("/drive/items", "folder_id={folder}", &["note"], |body, _| {
        assert_eq!(items(body).len(), 1);
    }),
    scoped("/drive/tree", "", &["folder", "note", "root"], anything),
    scoped(
        "/drive/resolve",
        "path=/Recibos/factura.txt",
        &["note", "folder"],
        anything,
    ),
    scoped("/drive/quick-access", "", &["folder", "note", "root"], |body, _| {
        assert_eq!(body["pinned"][0]["item_count"], 1);
        assert_eq!(body["pinned"].as_array().map(Vec::len), Some(1));
        assert_eq!(body["starred"].as_array().map(Vec::len), Some(1));
    }),
    scoped("/photos/timeline", "limit=200", &["photo"], anything),
    scoped("/photos/timeline", "filter=favorites", &["favorite"], anything),
    scoped("/photos/timeline", "filter=album:{album}", &["in_album"], anything),
    // Every space got a photo from this device.
    scoped(
        "/photos/timeline",
        "filter=device:dev_shared",
        &["from_device"],
        |body, seeded| {
            assert!(!body.to_string().contains(seeded.id("favorite")), "{body}");
        },
    ),
    scoped("/photos/timeline", "filter=device:{device}", &["from_device"], anything),
    scoped("/photos/timeline/index", "", &[], |body, seeded| {
        let text = body.to_string();
        let counted: i64 = counts(body).into_iter().sum();
        assert_eq!(counted, seeded.all("photo").len() as i64, "{text}");
    }),
    scoped("/photos/memories", "today=2026-06-10", &[], |body, seeded| {
        let days = items(body);
        assert_eq!(days.len(), 1, "{body}");
        assert_eq!(days[0]["count"], seeded.all("photo").len());
        let cover = days[0]["cover_asset_id"].as_str().unwrap();
        assert!(seeded.all("photo").iter().any(|id| id == cover));
    }),
    // The seeded photos have no thumbnails: analysed in the first call, nothing similar, nothing pending.
    scoped("/photos/cleanup", "kind=similar", &[], |body, _| {
        assert_eq!(body["groups"], json!([]), "{body}");
        assert_eq!(body["pending"], 0, "{body}");
    }),
    scoped("/photos/cleanup", "kind=screenshots", &[], |body, _| {
        assert_eq!(body["kind"], "screenshots", "{body}")
    }),
    scoped("/photos/cleanup", "kind=large_videos", &[], |body, _| {
        assert_eq!(body["selected_bytes"], 0, "{body}")
    }),
    scoped("/photos/albums", "", &["album"], |body, _| {
        assert_eq!(items(body).len(), 1)
    }),
    scoped("/trash", "", &["trashed"], |body, _| assert_eq!(items(body).len(), 1)),
    scoped("/search", "q=factura&limit=50", &["note", "root"], anything),
    scoped("/search", "q=recibos", &["folder"], anything),
    scoped("/search", "q=viaje", &["album"], anything),
    // The devices to choose from are those of the space.
    scoped("/search", "q=playa&limit=50", &["photo", "device"], every_photo_once),
    scoped(
        "/search",
        "q=playa&limit=50&type=document",
        &["photo", "device"],
        every_photo_once,
    ),
    scoped(
        "/search",
        "q=playa&device_id=dev_shared",
        &["from_device"],
        |body, _| {
            assert_eq!(items(body).len(), 1, "{body}");
            assert_eq!(counts(&body["facets"]), [1], "{body}");
        },
    ),
    scoped("/activity", "", &[], |body, seeded| {
        // Its photos, the note, the file at the root and perhaps the trashed one.
        let queued = body["uploads"]["queued"].as_i64().unwrap() as usize;
        let photos = seeded.all("photo").len();
        assert!(
            (photos + 2..=photos + 3).contains(&queued),
            "{}: {body}",
            seeded.space_id
        );
    }),
];

/// These also take `all`; it is the default of `/activity`.
const ALL_SPACES: [&str; 2] = ["/search", "/activity"];

/// Listing routes that do not tell spaces apart, and why.
const NOT_OF_A_SPACE: &[(&str, &str)] = &[
    ("/account", "the person"),
    ("/account/avatar", "the person"),
    ("/addons", "this device"),
    ("/admin/reindex/estimate", "maintenance of this device's index"),
    (
        "/backup/free-up-space/preview",
        "files of this device; each one names the space its copy is in",
    ),
    ("/backup/policy", "this device"),
    ("/backup/sources", "each source names its space"),
    ("/backup/status", "this device"),
    ("/backup/suggestions", "folders of this device"),
    ("/devices", "the person's devices"),
    ("/devices/removal", "the person's devices"),
    ("/events", "only says what changed"),
    ("/health", "the process"),
    ("/imports/takeout", "imports go to the personal space"),
    ("/jobs", "work of this device"),
    ("/people", "people come from the personal space's photos"),
    ("/people/status", "this device"),
    ("/people/suggestions", "questions about the people and pets above"),
    (
        "/pairing/phone/registration",
        "this device's phone mailbox registration",
    ),
    ("/pairing/requests", "the person's devices"),
    ("/public-links", "links this device made from its own library"),
    ("/settings", "this device"),
    ("/settings/export", "this device"),
    ("/settings/schema", "this device"),
    ("/settings/values", "this device"),
    ("/smart-search", "this device's index"),
    ("/smart-search/license", "text"),
    ("/spaces", "the spaces themselves"),
    ("/spaces/joins", "the spaces themselves"),
    ("/spaces/transfers", "each one names its two spaces"),
    ("/storage/local", "disk of this device"),
    ("/sync/status", "one entry per space"),
    ("/telegram/chats", "Telegram"),
    ("/telegram/import/media", "Telegram"),
    ("/telemetry", "usage statistics of this device"),
    ("/vault", "the personal vault"),
    ("/version", "the process"),
    ("/work/summary", "work of this device"),
];

fn anything(_: &Value, _: &Seeded) {}

/// A search that finds all the photos, whose facets count those of no other space.
fn every_photo_once(body: &Value, seeded: &Seeded) {
    let photos = seeded.all("photo").len();
    assert_eq!(items(body).len(), photos, "{body}");
    assert_eq!(
        counts(&body["facets"]).into_iter().sum::<i64>(),
        photos as i64,
        "{body}"
    );
}

/// Every `count` in `body`.
fn counts(body: &Value) -> Vec<i64> {
    match body {
        Value::Array(all) => all.iter().flat_map(counts).collect(),
        Value::Object(fields) => fields
            .iter()
            .flat_map(|(name, value)| match (name.as_str(), value.as_i64()) {
                ("count", Some(count)) => vec![count],
                _ => counts(value),
            })
            .collect(),
        _ => Vec::new(),
    }
}

// What each space holds --------------------------------------------------------------------------------------------

struct Seeded {
    space_id: String,
    ids: BTreeMap<&'static str, Vec<String>>,
}

impl Seeded {
    fn all(&self, kind: &str) -> &[String] {
        &self.ids[kind]
    }

    fn id(&self, kind: &str) -> &str {
        &self.all(kind)[0]
    }

    fn fill(&self, query: &str) -> String {
        self.ids.iter().fold(query.to_string(), |query, (kind, ids)| {
            query.replace(&format!("{{{kind}}}"), &ids[0])
        })
    }
}

fn text_id(value: &Value) -> String {
    value["id"].as_str().expect("an id").to_string()
}

async fn upload(app: &App, name: &str, mime: &str, content: &[u8], fields: &[(&str, &str)]) -> Resp {
    let mut parts: Vec<Part> = fields.iter().map(|(name, value)| Part::text(name, value)).collect();
    parts.push(Part::file("file", name, mime, content));
    app.call("POST", "/api/assets/upload").multipart(&parts).send().await
}

/// The same names and bytes in every space; only `photos` differs, so counts do too.
async fn seed(app: &App, space_id: &str, photos: usize) -> Seeded {
    let in_space = [("space_id", space_id)];
    let folder = text_id(
        &app.post_json("/api/drive/folders", json!({"name": "Recibos", "space_id": space_id}))
            .await
            .expect(200),
    );
    app.put_json(&format!("/api/drive/folders/{folder}/pin"), json!({}))
        .await
        .expect(200);
    // The folder decides the space.
    let note = upload(
        app,
        "factura.txt",
        "text/plain",
        NOTE,
        &[("folder_id", folder.as_str())],
    )
    .await
    .expect(200);
    assert_eq!(note["space_id"], space_id);
    let note = text_id(&note);
    let root = text_id(
        &upload(app, "factura-raiz.txt", "text/plain", b"otra factura", &in_space)
            .await
            .expect(200),
    );
    let mut photo = Vec::new();
    for index in 0..photos {
        let name = format!("playa-{index}.txt");
        let fields = [("space_id", space_id), ("mode", "photos")];
        let added = upload(app, &name, "text/plain", name.as_bytes(), &fields)
            .await
            .expect(200);
        assert_eq!(
            (&added["space_id"], &added["duplicate"]),
            (&json!(space_id), &json!(false))
        );
        photo.push(text_id(&added));
    }
    exec_sql(
        &app.data_dir(),
        &format!(
            "UPDATE assets SET taken_local = '2025-06-10T10:00:00' WHERE id IN ('{}')",
            photo.join("', '")
        ),
    );
    for asset_id in [&note, &photo[0]] {
        app.post_json(&format!("/api/photos/{asset_id}/favorite"), json!({"favorite": true}))
            .await
            .expect(200);
    }
    let album = text_id(
        &app.post_json("/api/photos/albums", json!({"title": "Viaje", "space_id": space_id}))
            .await
            .expect(200),
    );
    app.post_json(
        &format!("/api/photos/albums/{album}/items"),
        json!({"asset_id": photo[1]}),
    )
    .await
    .expect(200);
    let device = format!("only_{space_id}");
    for device_id in ["dev_shared", device.as_str()] {
        exec_sql(
            &app.data_dir(),
            &format!(
                "INSERT INTO asset_sources (asset_id, device_id, kind, label, added_at) \
                 SELECT id, '{device_id}', 'upload', '', created_at FROM assets WHERE id = '{}'",
                photo[2]
            ),
        );
    }
    let trashed = text_id(
        &upload(app, "factura-vieja.txt", "text/plain", b"factura vieja", &in_space)
            .await
            .expect(200),
    );
    app.delete(&format!("/api/assets/{trashed}")).await.expect(200);

    let database = catalog(&app.data_dir());
    let assets = SQLiteAssetRepository::new(database.clone());
    let index = SQLiteFTSSearchIndex::new(database, Arc::new(SystemClock));
    for asset_id in [&note, &root].into_iter().chain(&photo) {
        let asset = assets.get(asset_id).await.unwrap().expect("the asset");
        index.index_asset(&asset).await.unwrap();
    }
    Seeded {
        space_id: space_id.to_string(),
        ids: BTreeMap::from([
            ("folder", vec![folder]),
            ("note", vec![note]),
            ("root", vec![root]),
            ("favorite", vec![photo[0].clone()]),
            ("in_album", vec![photo[1].clone()]),
            ("from_device", vec![photo[2].clone()]),
            ("device", vec![device]),
            ("photo", photo),
            ("album", vec![album]),
            ("trashed", vec![trashed]),
        ]),
    }
}

/// Ana's own library and two shared spaces, with look-alike content.
async fn three_spaces(root: &Path) -> (Person, Vec<Seeded>) {
    let (ana, _) = Person::with_vault(root, "ana", ANA).await;
    let family = ana.create_space("Familia").await;
    let friends = ana.create_space("Amigos").await;
    let mut spaces = Vec::new();
    for (space_id, photos) in [(PERSONAL, 3), (family.as_str(), 4), (friends.as_str(), 5)] {
        spaces.push(seed(&ana.app, space_id, photos).await);
    }
    (ana, spaces)
}

fn url(route: &Scoped, seeded: &Seeded, space: Option<&str>) -> String {
    let mut query = seeded.fill(route.query);
    if let Some(space) = space {
        if !query.is_empty() {
            query.push('&');
        }
        query.push_str(&format!("space={space}"));
    }
    format!("/api{}?{query}", route.path)
}

// Isolation -------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn each_scope_shows_only_its_own_items() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, spaces) = three_spaces(dir.path()).await;
    for route in SCOPED {
        for seeded in &spaces {
            // The personal space is also what a client that knows no spaces gets.
            let mut asked = vec![Some(seeded.space_id.as_str())];
            if seeded.space_id == PERSONAL && route.path != "/activity" {
                asked.push(None);
            }
            for space in asked {
                let path = url(route, seeded, space);
                let answer = ana.app.get(&path).await;
                let body = answer.expect(200);
                let text = answer.text();
                for kind in route.shows {
                    for id in seeded.all(kind) {
                        assert!(text.contains(id.as_str()), "{path} lacks its {kind}: {text}");
                    }
                }
                for other in spaces.iter().filter(|other| other.space_id != seeded.space_id) {
                    for (kind, ids) in &other.ids {
                        for id in ids {
                            assert!(
                                !text.contains(id.as_str()),
                                "{path} shows a {kind} of {}",
                                other.space_id
                            );
                        }
                    }
                }
                (route.check)(&body, seeded);
            }
        }
        let everything = url(route, &spaces[0], Some("all"));
        if !ALL_SPACES.contains(&route.path) {
            ana.app.get(&everything).await.expect_error(404, "space_not_found");
        }
        let unknown = url(route, &spaces[0], Some("spc_AAAAAAAAAAAAAAAAAAAAAA"));
        ana.app.get(&unknown).await.expect_error(404, "space_not_found");
    }
}

#[tokio::test]
async fn every_listing_route_is_classified() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(common::migrated_local_settings(dir.path()));
    let contract = app.get("/openapi.json").await.expect(200);
    let exempt: BTreeSet<&str> = NOT_OF_A_SPACE.iter().map(|(path, _)| *path).collect();
    let scoped: BTreeSet<&str> = SCOPED.iter().map(|route| route.path).collect();
    for (path, operations) in contract["paths"].as_object().unwrap() {
        let Some(operation) = operations.get("get") else {
            continue;
        };
        let path = path.trim_start_matches("/api");
        let takes_space = operation["parameters"]
            .as_array()
            .is_some_and(|all| all.iter().any(|parameter| parameter["name"] == "space"));
        // Routes about one item act in its space.
        let of_an_item = path.contains('{');
        assert_eq!(
            takes_space,
            scoped.contains(path),
            "{path}: add it to SCOPED with what it shows"
        );
        assert!(
            takes_space || of_an_item || exempt.contains(path),
            "{path} lists something: give it `space` and add it to SCOPED, or say in NOT_OF_A_SPACE why not"
        );
    }
}

/// Uploads that wait their turn.
async fn waiting(app: &App, query: &str) -> i64 {
    let activity = app.get(&format!("/api/activity{query}")).await.expect(200);
    activity["uploads"]["queued"].as_i64().unwrap()
}

#[tokio::test]
async fn search_and_activity_cover_every_space_and_say_which() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, spaces) = three_spaces(dir.path()).await;
    let found = ana
        .app
        .get("/api/search?q=factura&limit=50&space=all")
        .await
        .expect(200);
    for seeded in &spaces {
        for kind in ["note", "root"] {
            let hit = items(&found)
                .into_iter()
                .find(|hit| hit["asset_id"] == seeded.id(kind))
                .unwrap_or_else(|| panic!("{kind} of {}: {found}", seeded.space_id));
            assert_eq!(hit["space_id"], seeded.space_id.as_str());
        }
    }

    // What waits to be sent, of each space and in total.
    let mut total = 0;
    for seeded in &spaces {
        let queued = waiting(&ana.app, &format!("?space={}", seeded.space_id)).await;
        assert!(queued > 0, "{}", seeded.space_id);
        total += queued;
    }
    assert_eq!(waiting(&ana.app, "").await, total);
    assert_eq!(waiting(&ana.app, "?space=all").await, total);
}

async fn page(app: &App, path: &str, space: &str, cursor: Option<&str>) -> Resp {
    let mut query = vec![("space", space)];
    query.extend(cursor.map(|cursor| ("cursor", cursor)));
    app.call("GET", &format!("/api{path}")).query(&query).send().await
}

#[tokio::test]
async fn a_cursor_only_continues_the_listing_it_came_from() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, spaces) = three_spaces(dir.path()).await;
    for seeded in &spaces {
        let album = json!({"title": "Otro viaje", "space_id": seeded.space_id});
        ana.post("/photos/albums", album).await.expect(200);
        ana.request("DELETE", &format!("/assets/{}", seeded.id("root")), None)
            .await
            .expect(200);
    }
    for path in [
        "/drive/items?limit=1",
        "/photos/timeline?limit=1",
        "/photos/albums?limit=1",
        "/trash?limit=1",
        "/search?q=playa&limit=1",
    ] {
        let mut cursors = Vec::new();
        for seeded in &spaces {
            let first = page(&ana.app, path, &seeded.space_id, None).await.expect(200);
            let cursor = first["next_cursor"].as_str().expect("a second page").to_string();
            page(&ana.app, path, &seeded.space_id, Some(&cursor)).await.expect(200);
            cursors.push(cursor);
        }
        for (index, seeded) in spaces.iter().enumerate() {
            for (from, cursor) in cursors.iter().enumerate() {
                if from != index {
                    let answer = page(&ana.app, path, &seeded.space_id, Some(cursor)).await;
                    assert_eq!(answer.code(), 400, "{path} {from} -> {index}: {}", answer.text());
                }
            }
        }
    }
}

#[tokio::test]
async fn selections_lookups_and_emptying_the_trash_stay_in_the_space() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, spaces) = three_spaces(dir.path()).await;
    let sha256 = {
        let note = ana
            .app
            .get(&format!("/api/assets/{}", spaces[0].id("note")))
            .await
            .expect(200);
        note["sha256"].as_str().unwrap().to_string()
    };
    for seeded in &spaces {
        let space_id = seeded.space_id.as_str();
        let selection = ana
            .app
            .post_json("/api/photos/selection", json!({"filter": "all", "space_id": space_id}))
            .await
            .expect(200);
        assert_eq!(selection["count"], seeded.all("photo").len(), "{space_id}");
        let found = ana
            .app
            .post_json("/api/assets/lookup", json!({"sha256": [sha256], "space_id": space_id}))
            .await
            .expect(200);
        assert_eq!(found["items"][&sha256]["asset"]["id"], seeded.id("note"), "{space_id}");
        let ensured = ana
            .app
            .post_json(
                "/api/drive/folders/ensure",
                json!({"path": "/Recibos", "space_id": space_id}),
            )
            .await
            .expect(200);
        assert_eq!(ensured["folder"]["id"], seeded.id("folder"), "{space_id}");
        assert_eq!(ensured["created"], json!([]), "{space_id}");
    }
    let family = &spaces[1];
    let emptied = ana
        .app
        .post(&format!("/api/trash/empty?space={}", family.space_id))
        .await
        .expect(200);
    assert_eq!(
        (&emptied["purged"], &emptied["kept"]),
        (&json!(1), &json!(0)),
        "{emptied}"
    );
    for seeded in &spaces {
        let trash = ana
            .app
            .get(&format!("/api/trash?space={}", seeded.space_id))
            .await
            .expect(200);
        let expected = usize::from(seeded.space_id != family.space_id);
        assert_eq!(items(&trash).len(), expected, "{}", seeded.space_id);
    }
}

// Mixing ----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn one_request_never_mixes_spaces() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, spaces) = three_spaces(dir.path()).await;
    let app = &ana.app;
    for (from, to) in [(0, 1), (1, 0), (1, 2)] {
        let (from, to) = (&spaces[from], &spaces[to]);
        let both = json!([from.id("photo"), to.id("photo")]);
        let requests = [
            (
                "POST",
                format!("/drive/items/{}/move", from.id("note")),
                json!({"folder_id": to.id("folder")}),
            ),
            (
                "PATCH",
                format!("/drive/folders/{}", from.id("folder")),
                json!({"parent_id": to.id("folder")}),
            ),
            (
                "POST",
                format!("/photos/albums/{}/items", to.id("album")),
                json!({"asset_id": from.id("photo")}),
            ),
            (
                "POST",
                "/photos/bulk".to_string(),
                json!({"action": "add_to_album", "album_id": to.id("album"), "asset_ids": [from.id("photo")]}),
            ),
            (
                "POST",
                "/photos/bulk".to_string(),
                json!({"action": "move", "folder_id": to.id("folder"), "asset_ids": [from.id("photo")]}),
            ),
            (
                "POST",
                "/photos/bulk".to_string(),
                json!({"action": "favorite", "asset_ids": both}),
            ),
            (
                "POST",
                "/photos/bulk".to_string(),
                json!({"action": "trash", "asset_ids": both}),
            ),
            (
                "POST",
                "/trash/restore".to_string(),
                json!({"ids": [from.id("trashed"), to.id("trashed")]}),
            ),
            (
                "POST",
                "/drive/folders".to_string(),
                json!({"name": "Otra", "parent_id": to.id("folder"), "space_id": from.space_id}),
            ),
        ];
        for (method, path, body) in requests {
            let answer = app.request(method, &format!("/api{path}"), Some(body.clone())).await;
            assert_eq!(answer.code(), 400, "{method} {path} {body}: {}", answer.text());
            assert_eq!(answer.error_code(), "space_mismatch", "{method} {path} {body}");
        }
        let fields = [("folder_id", to.id("folder")), ("space_id", from.space_id.as_str())];
        upload(app, "nueva.txt", "text/plain", b"nueva", &fields)
            .await
            .expect_error(400, "space_mismatch");
        let listing = format!("/api/drive/items?folder_id={}&space={}", to.id("folder"), from.space_id);
        app.get(&listing).await.expect_error(400, "space_mismatch");
    }
    // Nothing moved, and a folder is listed in its own space without naming it.
    for seeded in &spaces {
        let inside = app
            .get(&format!("/api/drive/items?folder_id={}", seeded.id("folder")))
            .await
            .expect(200);
        assert_eq!(items(&inside)[0]["id"], seeded.id("note"), "{}", seeded.space_id);
        assert_eq!(items(&inside).len(), 1);
        let photo = app
            .get(&format!("/api/assets/{}", seeded.all("photo")[2]))
            .await
            .expect(200);
        assert_eq!(photo["favorite"], false, "{}", seeded.space_id);
    }
}

// Duplicates and usage --------------------------------------------------------------------------------------------

#[tokio::test]
async fn copies_are_duplicates_and_count_only_in_their_space() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let family = ana.create_space("Familia").await;
    let friends = ana.create_space("Amigos").await;
    let mut ids = Vec::new();
    for space_id in [PERSONAL, family.as_str(), friends.as_str()] {
        let first = upload(&ana.app, "a.txt", "text/plain", NOTE, &[("space_id", space_id)])
            .await
            .expect(200);
        assert_eq!(
            (&first["duplicate"], &first["space_id"]),
            (&json!(false), &json!(space_id))
        );
        ids.push(text_id(&first));
    }
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 3);
    // The newest copy is another space's: each still finds its own.
    for (space_id, id) in [PERSONAL, family.as_str(), friends.as_str()].into_iter().zip(&ids) {
        let again = upload(&ana.app, "b.txt", "text/plain", NOTE, &[("space_id", space_id)])
            .await
            .expect(200);
        assert_eq!(
            (&again["duplicate"], &again["id"]),
            (&json!(true), &json!(id)),
            "{space_id}"
        );
    }
    upload(
        &ana.app,
        "c.txt",
        "text/plain",
        b"solo de la familia",
        &[("space_id", family.as_str())],
    )
    .await
    .expect(200);

    let note = NOTE.len();
    let vault = ana.app.get("/api/vault").await.expect(200);
    assert_eq!(vault["usage"], json!({"files": 1, "bytes": note}));
    for (space_id, files, bytes) in [(&family, 2, note + 18), (&friends, 1, note)] {
        let space = ana.get(&format!("/spaces/{space_id}")).await.expect(200);
        assert_eq!(space["usage"], json!({"files": files, "bytes": bytes}));
    }
}

// Flag off --------------------------------------------------------------------------------------------------------

/// Scores depend on when they are computed.
fn without_scores(mut body: Value) -> Value {
    if let Some(all) = body["items"].as_array_mut() {
        for item in all {
            if let Some(item) = item.as_object_mut() {
                item.remove("score");
            }
        }
    }
    body
}

#[tokio::test]
async fn clients_without_spaces_see_the_same_library_with_the_flag_on_or_off() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, spaces) = three_spaces(dir.path()).await;
    let mine = &spaces[0];
    let routes = || SCOPED.iter().filter(|route| route.path != "/activity");
    let mut with_spaces = Vec::new();
    for route in routes() {
        let answer = ana.app.get(&url(route, mine, None)).await;
        assert!(!answer.text().contains("added_by"), "{}", route.path);
        with_spaces.push(without_scores(answer.expect(200)));
    }
    fresh_runtime();
    let off = App::new(Settings {
        spaces_enabled: false,
        ..ana.app.settings.clone()
    });
    for (route, before) in routes().zip(with_spaces) {
        let after = off.get(&url(route, mine, None)).await.expect(200);
        assert_eq!(without_scores(after), before, "{} {}", route.path, route.query);
        off.get(&url(route, mine, Some(&spaces[1].space_id)))
            .await
            .expect_error(404, "space_not_found");
    }
    for (path, body) in [
        (
            "/api/drive/folders",
            json!({"name": "Otra", "space_id": spaces[1].space_id}),
        ),
        // Its parent is in a space that is not open.
        (
            "/api/drive/folders",
            json!({"name": "Otra", "parent_id": spaces[1].id("folder")}),
        ),
        (
            "/api/photos/albums",
            json!({"title": "Otro", "space_id": spaces[1].space_id}),
        ),
    ] {
        off.post_json(path, body).await.expect_error(404, "space_not_found");
    }
}

#[tokio::test]
async fn what_is_left_of_a_space_that_is_not_mounted_cannot_be_read_by_id() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, spaces) = three_spaces(dir.path()).await;
    // Texts have no thumbnail of their own.
    exec_sql(
        &ana.app.data_dir(),
        &format!(
            "UPDATE blob_refs SET kind = 'thumbnail' WHERE asset_id = '{}'",
            spaces[1].id("root")
        ),
    );
    let by_id = |seeded: &Seeded| {
        let (folder, note, album) = (seeded.id("folder"), seeded.id("note"), seeded.id("album"));
        [
            format!("/api/assets/{note}"),
            format!("/api/assets/{note}/content"),
            format!("/api/assets/{note}/download"),
            format!("/api/photos/{}", seeded.id("photo")),
            format!("/api/photos/albums/{album}"),
            format!("/api/drive/items?folder_id={folder}"),
            format!("/api/drive/resolve?path=id:{note}"),
            format!("/api/drive/resolve?path=id:{folder}"),
            format!("/api/drive/tree?path=id:{folder}"),
        ]
    };
    let paths_of = |seeded: &Seeded| json!({"ids": [seeded.id("folder"), seeded.id("note")]});
    for seeded in &spaces {
        for path in by_id(seeded) {
            assert_eq!(ana.app.get(&path).await.code(), 200, "{path}");
        }
        let found = ana.post("/drive/paths", paths_of(seeded)).await.expect(200);
        assert_eq!(found["missing"], json!([]), "{}", seeded.space_id);
    }

    fresh_runtime();
    let off = App::new(Settings {
        spaces_enabled: false,
        ..ana.app.settings.clone()
    });
    for path in by_id(&spaces[0]) {
        assert_eq!(off.get(&path).await.code(), 200, "{path}");
    }
    let family = &spaces[1];
    let mut gone = by_id(family).to_vec();
    gone.push(format!("/api/assets/{}/thumbnail", family.id("root")));
    for path in gone {
        let answer = off.get(&path).await;
        assert_eq!(
            (answer.code(), answer.error_code().as_str()),
            (404, "space_not_found"),
            "{path}"
        );
    }
    let found = off.post_json("/api/drive/paths", paths_of(family)).await.expect(200);
    assert_eq!(found["paths"], json!({}));
    assert_eq!(found["missing"], json!([family.id("folder"), family.id("note")]));
}

// Two people ------------------------------------------------------------------------------------------------------

/// A 1x1 PNG whose bytes are unique to `label`.
fn png(label: &str) -> Vec<u8> {
    const PIXEL: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let mut bytes = base64::engine::general_purpose::STANDARD.decode(PIXEL).unwrap();
    bytes.extend_from_slice(label.as_bytes());
    bytes
}

/// Who this person's device says created a folder.
fn creator_of(person: &Person, folder_id: &str) -> Option<i64> {
    catalog(&person.app.data_dir())
        .with_conn(|conn| {
            let sql = "SELECT added_by_user_id FROM folders WHERE id = ?";
            Ok(conn.query_row(sql, [folder_id], |row| row.get(0))?)
        })
        .unwrap()
}

fn drive_folders(listing: &Value) -> BTreeSet<(String, String)> {
    items(listing)
        .iter()
        .filter(|item| item["type"] == "folder")
        .map(|item| (text_id(item), item["name"].as_str().unwrap().to_string()))
        .collect()
}

#[tokio::test]
async fn two_people_share_folders_albums_and_the_trash_and_see_who_did_what() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;

    // Apart from each other, both add a photo of the same month and a folder with the same name.
    let (fotos, year, month) = photo_folder_ids(&space, NaiveDate::from_ymd_opt(2025, 6, 10).unwrap());
    let mut photos = Vec::new();
    for (person, name) in [(&ana, "ana"), (&carlos, "carlos")] {
        let filename = "IMG_20250610_101500.png";
        let photo = upload(
            &person.app,
            filename,
            "image/png",
            &png(name),
            &[("space_id", space.as_str())],
        )
        .await
        .expect(200);
        assert_eq!(
            photo["folder_id"],
            month.as_str(),
            "the same dated folder on every device"
        );
        let photo = text_id(&photo);
        upload_originals(&person.app.settings, &[photo.as_str()]).await;
        photos.push(photo);
        person
            .post("/drive/folders", json!({"name": "Recibos", "space_id": space}))
            .await
            .expect(200);
    }
    let album = text_id(
        &ana.post("/photos/albums", json!({"title": "Viaje", "space_id": space}))
            .await
            .expect(200),
    );
    settle(&[&ana, &carlos]).await;

    let root = format!("/drive/items?space={space}");
    let folders = drive_folders(&ana.get(&root).await.expect(200));
    assert_eq!(
        folders,
        drive_folders(&carlos.get(&root).await.expect(200)),
        "both see the same"
    );
    let named = |name: &str| folders.iter().filter(|(_, found)| found == name).count();
    // Names are not unique: nobody's folder disappears.
    assert_eq!(named("Recibos"), 2);
    for person in [&ana, &carlos] {
        let inside = person.get(&format!("/drive/items?folder_id={month}")).await.expect(200);
        let ids: BTreeSet<String> = items(&inside).iter().map(text_id).collect();
        assert_eq!(
            ids,
            photos.iter().cloned().collect(),
            "one folder of that month with both"
        );
        assert!(items(&person.get("/drive/items").await.expect(200)).is_empty());
        // Both made the dated folders; Ana's came first to the channel.
        for folder in [&fotos, &year, &month] {
            assert_eq!(creator_of(person, folder), Some(ANA), "{folder}");
        }
    }

    // Who added each, as the other sees it.
    let seen = carlos.get(&format!("/photos/{}", photos[0])).await.expect(200);
    assert_eq!(seen["added_by"], json!({"user_id": ANA, "name": "Ana Demo"}));
    let albums = carlos.get(&format!("/photos/albums?space={space}")).await.expect(200);
    assert_eq!(items(&albums)[0]["id"], album.as_str());
    assert_eq!(items(&albums)[0]["added_by"]["user_id"], ANA);
    let inside = ana.get(&format!("/drive/items?folder_id={month}")).await.expect(200);
    let theirs = items(&inside).into_iter().find(|item| item["id"] == photos[1].as_str());
    assert_eq!(
        theirs.expect("Carlos's photo")["asset"]["added_by"]["name"],
        "Carlos Ruiz"
    );

    // Anyone organizes and trashes; both see who trashed it, and either restores it.
    carlos
        .post(&format!("/photos/albums/{album}/items"), json!({"asset_id": photos[0]}))
        .await
        .expect(200);
    carlos
        .request("DELETE", &format!("/assets/{}", photos[0]), None)
        .await
        .expect(200);
    settle(&[&carlos, &ana]).await;
    for person in [&ana, &carlos] {
        let trash = items(&person.get(&format!("/trash?space={space}")).await.expect(200));
        assert_eq!(trash.len(), 1, "{trash:?}");
        assert_eq!(trash[0]["space_id"], space.as_str());
        assert_eq!(trash[0]["added_by"]["user_id"], ANA);
        assert_eq!(
            trash[0]["deleted_by"],
            json!({"user_id": CARLOS, "name": "Carlos Ruiz"})
        );
        assert!(items(&person.get("/trash").await.expect(200)).is_empty());
    }
    ana.post("/trash/restore", json!({"ids": [photos[0]]}))
        .await
        .expect(200);
    settle(&[&ana, &carlos]).await;
    let timeline = carlos.get(&format!("/photos/timeline?space={space}")).await;
    assert!(photos.iter().all(|id| timeline.text().contains(id.as_str())));

    // Only Ana may delete the month for good, and it ends the same for both.
    carlos
        .request("DELETE", &format!("/drive/folders/{month}"), None)
        .await
        .expect(200);
    settle(&[&carlos, &ana]).await;
    carlos
        .post("/trash/purge", json!({"ids": [month]}))
        .await
        .expect_error(403, "space_purge_not_allowed");
    let purged = ana.post("/trash/purge", json!({"ids": [month]})).await.expect(200);
    assert_eq!(
        (&purged["kept"], &purged["deferred"]),
        (&json!(0), &json!([])),
        "{purged}"
    );
    settle(&[&ana, &carlos]).await;
    for person in [&ana, &carlos] {
        let trash = person.get(&format!("/trash?space={space}")).await.expect(200);
        assert!(items(&trash).is_empty(), "{trash}");
    }

    // A later photo of that month brings it back for both, made by whoever added it.
    let later = upload(
        &carlos.app,
        "IMG_20250610_120000.png",
        "image/png",
        &png("later"),
        &[("space_id", space.as_str())],
    )
    .await
    .expect(200);
    assert_eq!(later["folder_id"], month.as_str());
    let later = text_id(&later);
    upload_originals(&carlos.app.settings, &[later.as_str()]).await;
    settle(&[&carlos, &ana]).await;
    for person in [&ana, &carlos] {
        let inside = person.get(&format!("/drive/items?folder_id={month}")).await.expect(200);
        let ids: Vec<String> = items(&inside).iter().map(text_id).collect();
        assert_eq!(ids, [later.as_str()], "{inside}");
        assert_eq!(creator_of(person, &month), Some(CARLOS));
    }
}

#[tokio::test]
async fn what_another_member_added_is_news_until_it_was_shown() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;
    let events = format!("/spaces/{space}/events");
    assert_eq!(ana.get(&events).await.expect(200), json!({"items": []}));

    let fields = [("space_id", space.as_str())];
    let added = upload(&carlos.app, "recibo.txt", "text/plain", b"recibo de Carlos", &fields).await;
    let added = text_id(&added.expect(200));
    upload_originals(&carlos.app.settings, &[added.as_str()]).await;
    settle(&[&carlos, &ana]).await;

    let news = items(&ana.get(&events).await.expect(200));
    assert_eq!(news.len(), 1, "{news:?}");
    let entry = &news[0];
    assert_eq!(
        common::keys(entry),
        [
            "count",
            "day",
            "id",
            "kind",
            "last_at",
            "media_count",
            "notify",
            "sample_asset_ids",
            "samples",
            "seen",
            "user"
        ]
    );
    assert_eq!(entry["user"], json!({"user_id": CARLOS, "name": "Carlos Ruiz"}));
    assert_eq!((&entry["kind"], &entry["count"]), (&json!("added"), &json!(1)));
    assert_eq!(entry["media_count"], 0, "a note is not a photo");
    assert_eq!(entry["sample_asset_ids"], json!([added]));
    let there = ana.get(&format!("/assets/{added}")).await.expect(200);
    assert_eq!(
        entry["samples"],
        json!([{"asset_id": added, "kind": there["kind"], "name": "recibo.txt", "folder_id": there["folder_id"]}])
    );
    assert_eq!(there["kind"], "document");
    assert_eq!((&entry["seen"], &entry["notify"]), (&json!(false), &json!(true)));
    assert!(items(&carlos.get(&events).await.expect(200)).is_empty(), "their own");

    let shown = json!([{"id": entry["id"], "count": entry["count"], "last_at": entry["last_at"]}]);
    let ack = format!("{events}/ack");
    for (mark, seen) in [("notified", false), ("seen", true)] {
        let after = ana.post(&ack, json!({"mark": mark, "items": shown})).await.expect(200);
        let entry = &items(&after)[0];
        assert_eq!(
            (&entry["seen"], &entry["notify"]),
            (&json!(seen), &json!(false)),
            "{mark}"
        );
    }
    assert_eq!(items(&ana.get(&events).await.expect(200))[0]["seen"], true);

    for query in ["limit=0", "limit=201"] {
        ana.get(&format!("{events}?{query}")).await.expect(422);
    }
    ana.post(&ack, json!({"mark": "read", "items": []})).await.expect(422);
    ana.get("/spaces/spc_nope/events")
        .await
        .expect_error(404, "space_not_found");
}

#[tokio::test]
async fn a_transfer_is_accepted_followed_and_cancelled() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let space = ana.create_space("Familia").await;
    let note = text_id(&upload(&ana.app, "nota.txt", "text/plain", NOTE, &[]).await.expect(200));
    let body =
        |ids: Value, target: &str, mode: &str| json!({"asset_ids": ids, "target_space_id": target, "mode": mode});

    for (ids, target, reason) in [
        (json!([]), space.as_str(), "nothing_selected"),
        (json!([note]), PERSONAL, "same_space"),
        (
            json!((0..2001).map(|n| format!("asset_{n}")).collect::<Vec<_>>()),
            space.as_str(),
            "too_many_ids",
        ),
    ] {
        let refused = ana.post("/spaces/transfer", body(ids, target, "copy")).await;
        let error = refused.expect_error(400, "validation_failed");
        assert_eq!(error["error"]["details"]["reason"], reason);
    }
    for (ids, target, code) in [
        (json!(["asset_nope"]), space.as_str(), "asset_not_found"),
        (json!([note]), "spc_nope", "space_not_found"),
    ] {
        let refused = ana.post("/spaces/transfer", body(ids, target, "move")).await;
        refused.expect_error(404, code);
    }
    ana.post("/spaces/transfer", body(json!([note]), &space, "swap"))
        .await
        .expect(422);
    for (method, path) in [("GET", ""), ("DELETE", ""), ("POST", "/undo")] {
        let answer = ana
            .request(method, &format!("/spaces/transfers/xfer_nope{path}"), None)
            .await;
        answer.expect_error(404, "space_transfer_not_found");
    }

    // What was selected in Fotos, instead of ids.
    let selected = ana
        .post("/photos/selection", json!({"asset_ids": [note]}))
        .await
        .expect(200);
    let of = |selection_id: &Value| json!({"selection_id": selection_id, "target_space_id": space, "mode": "copy"});
    ana.post("/spaces/transfer", of(&json!("sel_nope")))
        .await
        .expect_error(404, "selection_not_found");
    let mut both = of(&selected["selection_id"]);
    both["asset_ids"] = json!([note]);
    let error = ana
        .post("/spaces/transfer", both)
        .await
        .expect_error(400, "validation_failed");
    assert_eq!(error["error"]["details"]["reason"], "selection_and_ids");

    assert!(items(&ana.get("/spaces/transfers").await.expect(200)).is_empty());
    let copied = ana
        .post("/spaces/transfer", of(&selected["selection_id"]))
        .await
        .expect(202);
    assert_eq!(copied["accepted"], 1);
    let copied = format!("/spaces/transfers/{}", text_id_of(&copied, "transfer_id"));
    assert_eq!(ana.get(&copied).await.expect(200)["source_space_id"], PERSONAL);
    ana.request("DELETE", &copied, None).await.expect(200);

    // No worker runs here: the item waits.
    let started = ana
        .post("/spaces/transfer", body(json!([note, note]), &space, "move"))
        .await
        .expect(202);
    assert_eq!(started["accepted"], 1);
    let path = format!("/spaces/transfers/{}", text_id_of(&started, "transfer_id"));
    let running = ana.get(&path).await.expect(200);
    assert_eq!(
        common::keys(&running),
        [
            "cancelled",
            "copied",
            "created_at",
            "done",
            "failed",
            "failures",
            "finished_at",
            "id",
            "mode",
            "source_space_id",
            "state",
            "target_album_id",
            "target_space_id",
            "total",
            "undoable",
            "undone_at",
        ]
    );
    assert_eq!((&running["state"], &running["total"]), (&json!("running"), &json!(1)));
    assert_eq!(
        (&running["source_space_id"], &running["target_space_id"]),
        (&json!(PERSONAL), &json!(space))
    );
    // A client that starts again finds it, as it is.
    let found = ana.get("/spaces/transfers").await.expect(200);
    assert_eq!(items(&found), [running.clone()]);
    let cancelled = ana.request("DELETE", &path, None).await.expect(200);
    assert_eq!(
        (&cancelled["state"], &cancelled["cancelled"]),
        (&json!("cancelled"), &json!(1))
    );
    assert_eq!(cancelled["undoable"], false);
    assert!(!cancelled["finished_at"].is_null());
    assert_eq!(
        ana.request("DELETE", &path, None).await.expect(200),
        cancelled,
        "again changes nothing"
    );
    let left = ana.get("/spaces/transfers").await.expect(200);
    assert!(items(&left).is_empty(), "nothing to follow nor to undo: {left}");
    let kept = ana.get("/drive/items").await.expect(200);
    assert!(items(&kept).iter().any(|item| item["id"] == note.as_str()), "{kept}");
}

#[tokio::test]
async fn a_folder_is_backed_up_to_the_space_chosen_for_it() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let space = ana.create_space("Familia").await;
    let folder = dir.path().join("Fotos de Ana");
    std::fs::create_dir(&folder).unwrap();

    let new_source = |space_id: &str| json!({"path": folder, "space_id": space_id});
    let refused = ana.post("/backup/sources", new_source("spc_nope")).await;
    refused.expect_error(404, "space_not_found");
    let source = ana.post("/backup/sources", new_source(&space)).await.expect(200);
    assert_eq!(source["space_id"], space.as_str());
    assert!(source["since_ms"].is_i64(), "only new photos: {source}");
    assert_eq!(source["error"], Value::Null);

    let path = format!("/backup/sources/{}", text_id(&source));
    let personal = ana.patch(&path, json!({"space_id": PERSONAL})).await.expect(200);
    assert_eq!(
        (&personal["space_id"], &personal["since_ms"]),
        (&json!(PERSONAL), &source["since_ms"])
    );
    let renamed = ana.patch(&path, json!({"label": "Cámara"})).await.expect(200);
    assert_eq!(
        renamed["space_id"], PERSONAL,
        "a client that does not send it changes nothing"
    );
    ana.patch(&path, json!({"space_id": "spc_nope"}))
        .await
        .expect_error(404, "space_not_found");
}

fn text_id_of(value: &Value, key: &str) -> String {
    value[key].as_str().expect("an id").to_string()
}
