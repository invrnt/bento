use chrono::Utc;
use serde_json::json;

use bento_domain::people::{
    DetectedFace, FACE_DIMS, FACES_MODEL, FaceLabel, FacesRecord, PetsRecord, SubjectKind, Verdict, group_faces,
    normalize,
};
use bento_domain::pets::{DetectedPet, PET_DIMS, PET_INDEX_BASE, PETS_MODEL, PetKind};
use bento_ports::people::{PeopleStorePort, PersonRow};

use super::*;
use crate::db::engine::Database;

fn vector(axis: usize, tilt: f32) -> Vec<f32> {
    let mut v = vec![0.0; FACE_DIMS];
    v[axis] = 1.0;
    v[(axis + 1) % FACE_DIMS] = tilt;
    normalize(&v)
}

fn record(vectors: &[Vec<f32>]) -> FacesRecord {
    FacesRecord {
        model: FACES_MODEL.into(),
        items: vectors
            .iter()
            .map(|v| DetectedFace {
                bbox: [0.1, 0.1, 0.2, 0.3],
                landmarks: [[0.15, 0.2]; 5],
                score: 0.9,
                sharpness: 0.0,
                small: false,
                vector: v.clone(),
            })
            .collect(),
    }
}

fn seed(db: &Database, ids: &[(&str, &str)]) {
    db.with_conn(|conn| {
        for (id, taken) in ids {
            conn.execute(
                "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                 processing_state, favorite, created_at, updated_at, taken_local, space_id) \
                 VALUES (?, 'image', 'photos', 'a.jpg', 'a.jpg', 'image/jpeg', 1, ?, 'indexed', 0, ?, ?, ?, 'personal')",
                rusqlite::params![id, "a".repeat(64), "2026-01-01 00:00:00.000000", "2026-01-01 00:00:00.000000", taken],
            )?;
            conn.execute(
                "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, encryption_mode, \
                 format_version, created_at, space_id) VALUES (?, ?, 'local', 'preview', 'k', 1, 'none', 1, ?, 'personal')",
                rusqlite::params![format!("blob_{id}"), id, "2026-01-01 00:00:00.000000"],
            )?;
        }
        Ok(())
    })
    .unwrap();
}

async fn regroup(store: &SQLitePeopleStore) {
    if let Some(input) = store.grouping_input().await.unwrap() {
        let groups = group_faces(&input.faces, &input.people, &input.labels, &input.assigned);
        store.save_groups(&groups, input.revision).await.unwrap();
    }
}

#[tokio::test]
async fn analysis_grouping_naming_and_delete_all() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("bento.sqlite3")).unwrap();
    seed(
        &db,
        &[
            ("asset_a", "2024-01-01"),
            ("asset_b", "2024-01-02"),
            ("asset_c", "2024-01-03"),
        ],
    );
    let store = SQLitePeopleStore::new(db.clone());
    assert!(store.enabled().await.unwrap());
    assert_eq!(
        store.pending_assets(10).await.unwrap(),
        ["asset_c", "asset_b", "asset_a"]
    );
    assert_eq!(store.grouping_input().await.unwrap(), None, "nothing to group yet");

    store
        .save_faces("asset_a", &record(&[vector(0, 0.0), vector(9, 0.0)]))
        .await
        .unwrap();
    store.save_faces("asset_b", &record(&[vector(0, 0.1)])).await.unwrap();
    store.save_faces("asset_c", &record(&[])).await.unwrap();
    assert!(store.pending_assets(10).await.unwrap().is_empty());
    let counts = store.counts().await.unwrap();
    assert_eq!((counts.photos, counts.analyzed, counts.faces), (3, 3, 3));

    regroup(&store).await;
    assert_eq!(
        store.grouping_input().await.unwrap(),
        None,
        "grouped revision is current"
    );
    let groups = store.groups().await.unwrap();
    assert_eq!(groups.len(), 2);
    let big = groups.iter().find(|g| g.face_count == 2).unwrap();
    assert_eq!(big.photo_count, 2);
    assert_eq!(big.newest.as_deref(), Some("2024-01-02"));
    assert_eq!(big.cover.as_ref().unwrap().bbox, [0.1, 0.1, 0.2, 0.3]);
    assert_eq!(
        store.group_photos(&big.id, 0, 10).await.unwrap(),
        ["asset_b", "asset_a"]
    );

    // Naming: a person row (captured) and labels; the next round keeps the faces with the person.
    let person = PersonRow {
        id: "person_ana".into(),
        name: Some("Ana".into()),
        hidden: false,
        merged_into: None,
        created_at: Utc::now(),
        deleted_at: None,
    };
    store.save_person(&person).await.unwrap();
    let faces = store.group_faces(&big.id).await.unwrap();
    for (asset_id, idx) in &faces {
        let labels = vec![FaceLabel {
            asset_id: asset_id.clone(),
            idx: *idx,
            person_id: person.id.clone(),
            verdict: Verdict::Is,
        }];
        store.set_labels(asset_id, &labels).await.unwrap();
    }
    regroup(&store).await;
    let named = store.groups().await.unwrap();
    let ana = named.iter().find(|g| g.id == "person_ana").unwrap();
    assert_eq!((ana.name.as_deref(), ana.face_count), (Some("Ana"), 2));
    let faces_a = store.asset_faces("asset_a").await.unwrap();
    assert_eq!(faces_a[0].name.as_deref(), Some("Ana"));
    assert_eq!(faces_a[1].person_id, None);

    let cleared = store.delete_all().await.unwrap();
    assert_eq!(cleared, ["asset_a", "asset_b", "asset_c"]);
    assert!(store.groups().await.unwrap().is_empty());
    assert_eq!(store.person("person_ana").await.unwrap(), None);
    assert_eq!(store.pending_assets(10).await.unwrap().len(), 3);
}

fn pets(kinds: &[(PetKind, usize)]) -> PetsRecord {
    PetsRecord {
        model: PETS_MODEL.into(),
        items: kinds
            .iter()
            .map(|(kind, axis)| {
                let mut vector = vec![0.0; PET_DIMS];
                vector[*axis] = 1.0;
                DetectedPet {
                    bbox: [0.2, 0.2, 0.5, 0.5],
                    kind: *kind,
                    score: 0.9,
                    vector,
                }
            })
            .collect(),
    }
}

#[tokio::test]
async fn pets_share_photos_groups_and_corrections_with_faces() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("bento.sqlite3")).unwrap();
    seed(&db, &[("asset_a", "2024-01-01 10:00"), ("asset_b", "2024-01-02 10:00")]);
    let store = SQLitePeopleStore::new(db.clone());
    store.save_faces("asset_a", &record(&[vector(0, 0.0)])).await.unwrap();
    assert_eq!(store.pending_pet_assets(10).await.unwrap(), ["asset_b", "asset_a"]);
    store
        .save_pets("asset_a", &pets(&[(PetKind::Cat, 0), (PetKind::Dog, 1)]))
        .await
        .unwrap();
    store.save_pets("asset_b", &pets(&[(PetKind::Cat, 0)])).await.unwrap();
    assert!(store.pending_pet_assets(10).await.unwrap().is_empty());
    assert_eq!(store.pending_assets(10).await.unwrap(), ["asset_b"]);
    let counts = store.counts().await.unwrap();
    assert_eq!((counts.faces, counts.pets_analyzed, counts.pets), (1, 2, 3));

    regroup(&store).await;
    let groups = store.groups().await.unwrap();
    assert_eq!(groups.len(), 3);
    let cat = groups.iter().find(|group| group.kind == SubjectKind::Cat).unwrap();
    assert_eq!((cat.photo_count, cat.day_count), (2, 2));
    assert_eq!(cat.cover.as_ref().unwrap().idx, PET_INDEX_BASE);
    assert_eq!(store.group_samples(&cat.id, 1).await.unwrap().len(), 1);
    assert_eq!(store.group_samples(&cat.id, 4).await.unwrap().len(), 2);
    let kinds: Vec<SubjectKind> = store
        .asset_faces("asset_a")
        .await
        .unwrap()
        .iter()
        .map(|face| face.kind)
        .collect();
    assert_eq!(kinds, [SubjectKind::Person, SubjectKind::Cat, SubjectKind::Dog]);

    let label = |idx: u32, person: &str| FaceLabel {
        asset_id: "asset_a".into(),
        idx,
        person_id: person.into(),
        verdict: Verdict::Is,
    };
    let both = vec![label(0, "person_ana"), label(PET_INDEX_BASE, "person_luna")];
    store.set_labels("asset_a", &both).await.unwrap();
    assert_eq!(store.labels("asset_a").await.unwrap(), both);
    let input = store.pets_input().await.unwrap();
    assert_eq!(input.faces.len(), 3);
    assert!(input.faces.iter().all(|face| face.idx >= PET_INDEX_BASE));

    assert_eq!(store.delete_all().await.unwrap(), ["asset_a", "asset_b"]);
    assert_eq!(store.pending_pet_assets(10).await.unwrap().len(), 2);
}

#[test]
fn batch_lines_parse_faces_and_unreadable_images() {
    let line = json!({"faces": record(&[vector(1, 0.0)]).to_field()}).to_string();
    assert_eq!(parse_batch_line(&FACES_HELPER, &line).unwrap().unwrap().items.len(), 1);
    assert_eq!(
        parse_batch_line(&FACES_HELPER, r#"{"error": "unreadable"}"#).unwrap(),
        None
    );
    assert!(parse_batch_line(&FACES_HELPER, "nope").is_err());
    assert!(parse_batch_line(&FACES_HELPER, r#"{"faces": {"model": "", "items": []}}"#).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn the_helper_reads_the_paths_from_stdin_and_answers_each_one() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let helper = dir.path().join("bento-faces");
    let faces = json!({"faces": record(&[vector(1, 0.0)]).to_field()}).to_string();
    let script = format!(
        "#!/bin/sh\nwhile IFS= read -r path; do\n  case \"$path\" in\n    *bad*) echo '{{\"error\": \"unreadable\"}}' ;;\n    \
         *) echo '{faces}' ;;\n  esac\ndone\n"
    );
    std::fs::write(&helper, script).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

    let analyzer = FaceAddonAnalyzer::new(None, Some(helper));
    let results = analyzer
        .analyze(&[Path::new("/photos/good.jpg"), Path::new("/photos/bad.jpg")])
        .await
        .unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].as_ref().unwrap().items.len(), 1);
    assert_eq!(results[1], None);
}
