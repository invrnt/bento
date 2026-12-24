//! Batch queries of the folder and asset repositories on SQLite (`paths_for_ids` runs with fakes in
//! `bento-application/src/drive_paths.rs`, folder change capture in `tests/sync_capture_*.rs`).

use std::collections::{BTreeSet, HashSet};

use bento_domain::assets::{AssetKind, AssetMode};
use bento_domain::drive::Folder;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceScope};
use bento_ports::repositories::{AssetRepositoryPort, FolderRepositoryPort};

use super::SQLiteFolderRepository;
use crate::db::test_support::{make_named_asset, migrated_database, now};
use crate::repositories::assets::SQLiteAssetRepository;

fn folder(id: &str, name: &str, parent_id: Option<&str>, deleted: bool) -> Folder {
    Folder {
        id: id.into(),
        name: name.into(),
        parent_id: parent_id.map(str::to_string),
        created_at: now(),
        updated_at: now(),
        deleted_at: deleted.then(now),
        space_id: PERSONAL_SPACE_ID.into(),
        pin_position: None,
    }
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn set(values: &[&str]) -> HashSet<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

#[tokio::test]
async fn batch_queries() {
    let (_dir, db) = migrated_database();
    let folders = SQLiteFolderRepository::new(db.clone());
    let assets = SQLiteAssetRepository::new(db);
    for item in [
        folder("folder_a", "A", None, false),
        folder("folder_b", "B", Some("folder_a"), false),
        folder("folder_gone", "G", Some("folder_a"), true),
    ] {
        FolderRepositoryPort::add(&folders, &item).await.unwrap();
    }
    let (one, two) = ("1".repeat(64), "2".repeat(64));
    for (id, name, sha, folder_id) in [
        ("asset_root", "r.pdf", &one, None),
        ("asset_b2", "z.pdf", &two, Some("folder_b")),
        ("asset_b1", "a.pdf", &two, Some("folder_b")),
    ] {
        let asset = make_named_asset(id, name, sha, folder_id, AssetKind::Pdf, AssetMode::Drive);
        assets.add(&asset).await.unwrap();
    }

    let found = folders
        .get_many(&ids(&["folder_a", "folder_gone", "nope", "folder_a"]))
        .unwrap();
    assert_eq!(found.keys().cloned().collect::<HashSet<_>>(), set(&["folder_a"]));
    let roots: Vec<String> = folders
        .list_children(&[None], &SpaceScope::default())
        .unwrap()
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert_eq!(roots, ids(&["folder_a"]));
    let children: HashSet<String> = folders
        .list_children(&[None, Some("folder_a".to_string())], &SpaceScope::default())
        .unwrap()
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert_eq!(children, set(&["folder_a", "folder_b"]));
    let pair = ids(&["folder_a", "folder_b"]);
    assert_eq!(folders.ids_with_children(&pair, false).unwrap(), set(&["folder_a"]));
    assert_eq!(
        folders.ids_with_children(&pair, true).unwrap(),
        set(&["folder_a", "folder_b"])
    );

    let listed: Vec<String> = assets
        .list_in_folders(&[None, Some("folder_b".to_string())], None, &SpaceScope::default())
        .unwrap()
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(listed, ids(&["asset_root", "asset_b1", "asset_b2"])); // root first, then filename
    let capped: Vec<String> = assets
        .list_in_folders(&[Some("folder_b".to_string()), None], Some(2), &SpaceScope::default())
        .unwrap()
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(capped, ids(&["asset_root", "asset_b1"]));
    let by_id = assets.get_many(&ids(&["asset_b1", "nope"])).unwrap();
    assert_eq!(by_id.keys().cloned().collect::<HashSet<_>>(), set(&["asset_b1"]));
    let by_sha = assets
        .get_many_by_sha256(&[two.clone(), one.clone()], &SpaceScope::default())
        .unwrap();
    assert_eq!(
        by_sha.keys().cloned().collect::<BTreeSet<_>>(),
        BTreeSet::from([one.clone(), two.clone()])
    );

    // More ids than one `IN (...)` chunk.
    let many: Vec<String> = (0..1_200).map(|index| format!("folder_x{index:04}")).collect();
    assert!(folders.get_many(&many).unwrap().is_empty());
    let mut parents: Vec<Option<String>> = many.iter().cloned().map(Some).collect();
    parents.push(None);
    let roots: Vec<String> = folders
        .list_children(&parents, &SpaceScope::default())
        .unwrap()
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert_eq!(roots, ids(&["folder_a"]));
    let mut with_a = many.clone();
    with_a.push("folder_a".to_string());
    assert_eq!(folders.ids_with_children(&with_a, true).unwrap(), set(&["folder_a"]));
}
