//! People: the routes over faces found by the `faces` addon (`api/people-contract.md`). Faces are written straight
//! into the catalog, as a finished analysis or a peer's sync would leave them.

mod common;

use serde_json::{Value, json};

use bento_domain::people::{DetectedFace, FACE_DIMS, FACES_MODEL, FacesRecord};
use bento_domain::pets::{DetectedPet, PET_DIMS, PETS_MODEL, PetKind, PetsRecord};
use common::{App, Part, exec_sql, items, migrated_local_settings, serial};

const PNG: &[u8] = include_bytes!("fixtures/white-16x16.png");

async fn photo(app: &App, name: &str) -> String {
    // Bytes after the image's end keep every photo distinct.
    let mut content = PNG.to_vec();
    content.extend_from_slice(name.as_bytes());
    let parts = vec![
        Part::file("file", name, "image/png", &content),
        Part::text("mode", "photos"),
    ];
    let body = app
        .call("POST", "/api/assets/upload")
        .multipart(&parts)
        .send()
        .await
        .expect(200);
    body["id"].as_str().unwrap().to_string()
}

/// A face of person `who` (0, 1, …): their own axis plus a little of `jitter`'s.
fn face(who: usize, jitter: usize, x: f32) -> DetectedFace {
    let mut vector = vec![0.0_f32; FACE_DIMS];
    vector[who] = 1.0;
    vector[10 + jitter] = 0.15;
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    vector.iter_mut().for_each(|value| *value /= norm);
    DetectedFace {
        bbox: [x, 0.2, 0.3, 0.4],
        landmarks: [[0.5, 0.5]; 5],
        score: 0.95,
        sharpness: 0.8,
        small: false,
        vector,
    }
}

fn store_faces(app: &App, asset_id: &str, faces: Vec<DetectedFace>) {
    let record = FacesRecord {
        model: FACES_MODEL.to_string(),
        items: faces,
    };
    let field = record.to_field().to_string().replace('\'', "''");
    exec_sql(
        &app.data_dir(),
        &format!(
            "INSERT INTO asset_faces (asset_id, model, record, face_count, updated_at) \
             VALUES ('{asset_id}', '{FACES_MODEL}', '{field}', {}, '2026-12-30 12:00:00.000000')",
            record.items.len()
        ),
    );
}

/// Three photos of Ana, three of Luis and one of both.
async fn library(app: &App) -> (Vec<String>, String) {
    let mut photos = Vec::new();
    for n in 0..6 {
        let asset_id = photo(app, &format!("p{n}.png")).await;
        store_faces(app, &asset_id, vec![face(n / 3, n, 0.1)]);
        photos.push(asset_id);
    }
    let both = photo(app, "both.png").await;
    store_faces(app, &both, vec![face(0, 7, 0.1), face(1, 8, 0.6)]);
    (photos, both)
}

/// The group or person of the first face in `faces` (a photo's faces).
fn group_of(asset_id: &str, faces: &Value) -> String {
    faces["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|face| face["idx"] == 0)
        .and_then(|face| face["person_id"].as_str())
        .unwrap_or_else(|| panic!("no group for {asset_id}"))
        .to_string()
}

#[tokio::test]
async fn faces_group_by_person_and_naming_sticks() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(dir.path()));
    let empty = app.get("/api/people").await.expect(200);
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["status"]["enabled"], true);

    let (photos, both) = library(&app).await;
    let list = app.get("/api/people").await.expect(200);
    let people = items(&list);
    assert_eq!(people.len(), 2, "{list}");
    assert!(
        people
            .iter()
            .all(|person| person["named"] == false && person["face_count"] == 4)
    );
    assert_eq!(list["status"]["analyzed"], 7);
    assert_eq!(list["status"]["faces"], 8);

    let faces = app.get(&format!("/api/photos/{both}/faces")).await.expect(200);
    assert_eq!(faces["items"].as_array().unwrap().len(), 2);
    let ana_group = group_of(
        &photos[0],
        &app.get(&format!("/api/photos/{}/faces", photos[0])).await.expect(200),
    );
    assert!(ana_group.starts_with("grp_"));

    let ana = app
        .patch_json(&format!("/api/people/{ana_group}"), json!({"name": "  Ana  "}))
        .await
        .expect(200);
    assert_eq!(ana["name"], "Ana");
    assert_eq!(ana["named"], true);
    assert_eq!(ana["photo_count"], 4);
    let ana_id = ana["id"].as_str().unwrap().to_string();
    assert!(ana_id.starts_with("person_"));

    let first = app.get("/api/people").await.expect(200);
    assert_eq!(items(&first)[0]["name"], "Ana");
    let photos_page = app
        .get(&format!("/api/people/{ana_id}/photos?limit=3"))
        .await
        .expect(200);
    assert_eq!(items(&photos_page).len(), 3);
    assert_eq!(photos_page["next_cursor"], "3");
    let rest = app
        .get(&format!("/api/people/{ana_id}/photos?limit=3&cursor=3"))
        .await
        .expect(200);
    assert_eq!(items(&rest).len(), 1);
    assert_eq!(rest["next_cursor"], Value::Null);
    // The same photos as a timeline filter, so the person's page is the photo grid.
    let timeline = app
        .get(&format!("/api/photos/timeline?filter=person:{ana_id}"))
        .await
        .expect(200);
    let shown: usize = timeline["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["assets"].as_array().unwrap().len())
        .sum();
    assert_eq!(shown, 4, "{timeline}");

    // Not Ana, and back.
    let key = format!("{}:0", photos[0]);
    let removed = app
        .post_json(&format!("/api/people/{ana_id}/faces/remove"), json!({"faces": [key]}))
        .await
        .expect(200);
    assert_eq!(removed["photo_count"], 3);
    let faces = app.get(&format!("/api/photos/{}/faces", photos[0])).await.expect(200);
    assert_ne!(faces["items"][0]["person_id"], json!(ana_id));
    let restored = app
        .post_json(&format!("/api/people/{ana_id}/faces/restore"), json!({"faces": [key]}))
        .await
        .expect(200);
    assert_eq!(restored["photo_count"], 4);

    // Merge Luis's group into Ana by mistake, then name him apart again by undoing.
    let luis_group = items(&app.get("/api/people").await.expect(200))
        .into_iter()
        .find(|person| person["named"] == false)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let luis = app
        .patch_json(&format!("/api/people/{luis_group}"), json!({"name": "Luis"}))
        .await
        .expect(200);
    let luis_id = luis["id"].as_str().unwrap().to_string();
    let merged = app
        .post_json(&format!("/api/people/{luis_id}/merge"), json!({"into": ana_id}))
        .await
        .expect(200);
    assert_eq!(merged["id"], ana_id);
    assert_eq!(merged["photo_count"], 7);
    assert_eq!(items(&app.get("/api/people").await.expect(200)).len(), 1);
    let back = app.post(&format!("/api/people/{luis_id}/unmerge")).await.expect(200);
    assert_eq!(back["name"], "Luis");
    assert_eq!(back["photo_count"], 4);

    // Hidden people leave the list until asked for.
    app.patch_json(&format!("/api/people/{luis_id}"), json!({"hidden": true}))
        .await
        .expect(200);
    assert_eq!(items(&app.get("/api/people").await.expect(200)).len(), 1);
    assert_eq!(items(&app.get("/api/people?hidden=true").await.expect(200)).len(), 2);
}

#[tokio::test]
async fn switch_off_and_delete_everything() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(dir.path()));
    library(&app).await;

    let off = app
        .put_json("/api/people/status", json!({"enabled": false}))
        .await
        .expect(200);
    assert_eq!(off["enabled"], false);
    // Off keeps what was found.
    assert_eq!(items(&app.get("/api/people").await.expect(200)).len(), 2);
    app.put_json("/api/people/status", json!({"enabled": true}))
        .await
        .expect(200);

    let deleted = app.delete("/api/people").await.expect(200);
    assert_eq!(deleted["photos"], 7);
    let after = app.get("/api/people").await.expect(200);
    assert_eq!(after["items"], json!([]));
    assert_eq!(after["status"]["enabled"], false);
    assert_eq!(after["status"]["faces"], 0);
}

#[tokio::test]
async fn bad_requests_say_why() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(dir.path()));
    app.get("/api/people/person_missing")
        .await
        .expect_error(404, "person_not_found");
    app.patch_json("/api/people/grp_missing", json!({"name": "Ana"}))
        .await
        .expect_error(404, "person_not_found");
    app.patch_json("/api/people/grp_missing", json!({"name": "   "}))
        .await
        .expect_error(400, "validation_failed");
    assert_eq!(app.put_json("/api/people/status", json!({})).await.code(), 422);
}

/// Pet `who`, `tilt` away from its usual look.
fn pet(kind: PetKind, who: usize, tilt: f32, towards: usize) -> DetectedPet {
    let mut vector = vec![0.0_f32; PET_DIMS];
    vector[who] = 1.0;
    vector[towards] += tilt;
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    vector.iter_mut().for_each(|value| *value /= norm);
    DetectedPet {
        bbox: [0.2, 0.2, 0.5, 0.6],
        kind,
        score: 0.9,
        vector,
    }
}

fn store_pets(app: &App, asset_id: &str, day: &str, pets: Vec<DetectedPet>) {
    let record = PetsRecord {
        model: PETS_MODEL.to_string(),
        items: pets,
    };
    let field = record.to_field().to_string().replace('\'', "''");
    exec_sql(
        &app.data_dir(),
        &format!(
            "UPDATE assets SET taken_local = '{day} 10:00:00' WHERE id = '{asset_id}'; \
             INSERT INTO asset_pets (asset_id, model, record, pet_count, updated_at) \
             VALUES ('{asset_id}', '{PETS_MODEL}', '{field}', {}, '2026-12-30 12:00:00.000000')",
            record.items.len()
        ),
    );
}

fn named(list: &Value, name: &str) -> Value {
    items(list)
        .into_iter()
        .find(|person| person["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {list}"))
}

/// A cat in four photos of four days, and the same cat looking different (0.45 away) in two more.
async fn cat_library(app: &App) -> (Vec<String>, Vec<String>) {
    let (mut usual, mut odd) = (Vec::new(), Vec::new());
    for n in 0..4 {
        let asset_id = photo(app, &format!("cat{n}.png")).await;
        store_pets(
            app,
            &asset_id,
            &format!("2026-05-0{}", n + 1),
            vec![pet(PetKind::Cat, 0, 0.1, 10 + n)],
        );
        usual.push(asset_id);
    }
    for n in 0..2 {
        let asset_id = photo(app, &format!("odd{n}.png")).await;
        store_pets(app, &asset_id, "2026-06-01", vec![pet(PetKind::Cat, 0, 1.5, 50)]);
        odd.push(asset_id);
    }
    (usual, odd)
}

#[tokio::test]
async fn pets_are_listed_named_and_kept_apart_from_people() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(dir.path()));
    let (usual, odd) = cat_library(&app).await;
    store_faces(&app, &usual[0], vec![face(0, 0, 0.1)]);
    store_faces(&app, &usual[1], vec![face(0, 1, 0.1)]);
    store_faces(&app, &usual[2], vec![face(0, 2, 0.1)]);

    let list = app.get("/api/people").await.expect(200);
    let people = items(&list);
    assert_eq!(people.len(), 2, "a cat seen on one day is not listed: {list}");
    assert_eq!(list["status"]["pets_analyzed"], 6);
    assert_eq!(list["status"]["pets"], 6);
    assert_eq!(list["status"]["pets_available"], false);
    let cat = people.iter().find(|person| person["kind"] == "cat").unwrap();
    let person = people.iter().find(|person| person["kind"] == "person").unwrap();
    assert_eq!(cat["photo_count"], 4);
    assert_eq!(cat["cover"]["idx"], 1000);

    let refused = app
        .post_json(
            &format!("/api/people/{}/merge", cat["id"].as_str().unwrap()),
            json!({"into": person["id"]}),
        )
        .await
        .expect(400);
    assert_eq!(refused["error"]["code"], "validation_failed");

    let faces = app.get(&format!("/api/photos/{}/faces", usual[0])).await.expect(200);
    let kinds: Vec<&Value> = faces["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|face| &face["kind"])
        .collect();
    assert_eq!(kinds, ["person", "cat"]);

    let passing_by = app.get(&format!("/api/photos/{}/faces", odd[0])).await.expect(200);
    assert_eq!(passing_by["items"][0]["person_id"], Value::Null, "{passing_by}");

    // Naming both writes the corrections of the same photo without one erasing the other.
    for (id, name) in [(&cat["id"], "Luna"), (&person["id"], "Ana")] {
        app.patch_json(&format!("/api/people/{}", id.as_str().unwrap()), json!({"name": name}))
            .await
            .expect(200);
    }
    let list = app.get("/api/people").await.expect(200);
    assert_eq!(named(&list, "Luna")["photo_count"], 4);
    assert_eq!(named(&list, "Luna")["kind"], "cat");
    assert_eq!(named(&list, "Ana")["photo_count"], 3);
}

#[tokio::test]
async fn an_unsure_group_is_asked_about_and_the_answer_can_be_undone() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(dir.path()));
    let (_, odd) = cat_library(&app).await;
    let none = app.get("/api/people/suggestions").await.expect(200);
    assert_eq!(none["items"], json!([]), "nobody has a name yet");
    let list = app.get("/api/people").await.expect(200);
    let cat = items(&list)[0]["id"].as_str().unwrap().to_string();
    let luna = app
        .patch_json(&format!("/api/people/{cat}"), json!({"name": "Luna"}))
        .await
        .expect(200);

    let asked = app.get("/api/people/suggestions").await.expect(200);
    let questions = items(&asked);
    assert_eq!(questions.len(), 1, "{asked}");
    let question = &questions[0];
    assert_eq!(question["kind"], "cat");
    assert_eq!(question["photo_count"], 2);
    assert_eq!(question["samples"].as_array().unwrap().len(), 2);
    assert_eq!(question["candidates"][0]["id"], luna["id"]);
    let faces = question["faces"].clone();
    assert_eq!(faces.as_array().unwrap().len(), odd.len());

    let answer = json!({"faces": faces, "same": luna["id"], "different": []});
    app.post_json("/api/people/suggestions/answer", answer)
        .await
        .expect(204);
    let list = app.get("/api/people").await.expect(200);
    assert_eq!(named(&list, "Luna")["photo_count"], 6);
    let asked = app.get("/api/people/suggestions").await.expect(200);
    assert_eq!(asked["items"], json!([]));

    let undo = json!({"faces": faces, "people": [luna["id"]]});
    app.post_json("/api/people/suggestions/undo", undo.clone())
        .await
        .expect(204);
    let list = app.get("/api/people").await.expect(200);
    assert_eq!(named(&list, "Luna")["photo_count"], 4);
    let asked = app.get("/api/people/suggestions").await.expect(200);
    assert_eq!(items(&asked).len(), 1, "asked again: {asked}");

    // "No" is not asked again.
    let answer = json!({"faces": faces, "same": null, "different": [luna["id"]]});
    app.post_json("/api/people/suggestions/answer", answer)
        .await
        .expect(204);
    let asked = app.get("/api/people/suggestions").await.expect(200);
    assert_eq!(asked["items"], json!([]));
    app.post_json("/api/people/suggestions/undo", undo).await.expect(204);
    let asked = app.get("/api/people/suggestions").await.expect(200);
    assert_eq!(items(&asked).len(), 1);

    let nobody = json!({"faces": faces, "same": null, "different": []});
    app.post_json("/api/people/suggestions/answer", nobody)
        .await
        .expect(400);
    let unknown = json!({"faces": faces, "same": "person_nobody", "different": []});
    app.post_json("/api/people/suggestions/answer", unknown)
        .await
        .expect(404);
}
