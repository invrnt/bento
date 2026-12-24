use chrono::Duration;

use super::*;
use crate::db::test_support::{migrated_database, now};

const SPACE: &str = "spc_a";

fn transfer() -> SpaceTransfer {
    SpaceTransfer {
        id: "xfer_1".into(),
        mode: TransferMode::Move,
        source_space_id: "personal".into(),
        target_space_id: SPACE.into(),
        target_album_id: None,
        created_at: now(),
        updated_at: now(),
        cancelled_at: None,
        finished_at: None,
        undone_at: None,
    }
}

fn item(idx: i64, status: TransferItemStatus) -> TransferItem {
    TransferItem {
        transfer_id: "xfer_1".into(),
        idx,
        source_asset_id: format!("source_{idx}"),
        target_folder_id: None,
        copy_asset_id: format!("copy_{idx}"),
        created: false,
        status,
        error: None,
    }
}

fn sql(db: &Database, sql: &str) {
    db.with_conn(|conn| {
        conn.execute_batch(sql)?;
        Ok(())
    })
    .unwrap();
}

async fn repository(statuses: &[TransferItemStatus]) -> (tempfile::TempDir, Database, SQLiteSpaceTransferRepository) {
    let (dir, db) = migrated_database();
    let repository = SQLiteSpaceTransferRepository::new(db.clone());
    let items: Vec<TransferItem> = statuses
        .iter()
        .enumerate()
        .map(|(idx, status)| item(idx as i64, *status))
        .collect();
    repository.create(&transfer(), &items, &[]).await.unwrap();
    (dir, db, repository)
}

fn job(db: &Database, id: &str, kind: &str, status: &str, payload: &str) {
    sql(
        db,
        &format!(
            "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, created_at, updated_at) \
             VALUES ('{id}', '{kind}', '{status}', 1, '{payload}', 0, 5, '2026-01-01', '2026-01-01')"
        ),
    );
}

fn copy_with_blob(db: &Database, idx: i64, space_id: &str, backend: &str, blob_sha: &str) {
    sql(
        db,
        &format!(
            "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
             processing_state, created_at, updated_at, space_id) VALUES ('copy_{idx}', 'pdf', 'drive', 'a.pdf', 'a.pdf', \
             'application/pdf', 3, 'sha_{idx}', 'indexed', '2026-01-01', '2026-01-01', '{space_id}'); \
             INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at, \
             format_version, space_id) VALUES ('blob_{idx}', 'copy_{idx}', '{backend}', 'original', 'k{idx}', 3, \
             '{blob_sha}', '2026-01-01', 1, '{space_id}');"
        ),
    );
}

#[tokio::test]
async fn an_item_only_moves_on_from_where_the_caller_saw_it() {
    use TransferItemStatus::{Cancelled, Copying, Done, Pending};
    let (_dir, _db, repository) = repository(&[Pending]).await;
    assert_eq!(repository.get("xfer_1").await.unwrap(), Some(transfer()));
    let later = now() + Duration::minutes(1);
    let mut taken = item(0, Copying);
    taken.created = true;
    assert!(repository.advance(&taken, &[Pending], later).await.unwrap());
    assert!(
        !repository
            .advance(&item(0, Cancelled), &[Pending], later)
            .await
            .unwrap()
    );
    assert_eq!(repository.item("xfer_1", 0).await.unwrap(), Some(taken));
    assert!(!repository.finish("xfer_1", later).await.unwrap(), "it is still open");

    repository.advance(&item(0, Done), &[Copying], later).await.unwrap();
    assert!(repository.finish("xfer_1", later).await.unwrap());
    assert_eq!(
        repository.get("xfer_1").await.unwrap().unwrap().finished_at,
        Some(later)
    );
    // Retried: it runs again.
    repository.advance(&item(0, Copying), &[Done], later).await.unwrap();
    assert_eq!(repository.get("xfer_1").await.unwrap().unwrap().finished_at, None);
}

#[tokio::test]
async fn a_cancel_takes_the_waiting_items_and_their_jobs() {
    use TransferItemStatus::{Copying, Pending};
    let (_dir, db, repository) = repository(&[Pending, Copying, Pending]).await;
    for (idx, status) in [(0, "queued"), (1, "running")] {
        let payload = format!(r#"{{"transfer_id": "xfer_1", "idx": {idx}}}"#);
        job(&db, &format!("job_{idx}"), "space_transfer", status, &payload);
    }
    job(
        &db,
        "job_other",
        "space_transfer",
        "queued",
        r#"{"transfer_id": "xfer_2", "idx": 0}"#,
    );
    let unattended = repository.unattended(10).await.unwrap();
    assert_eq!(
        unattended.iter().map(|item| item.idx).collect::<Vec<_>>(),
        [2],
        "nobody will copy that one"
    );

    assert_eq!(repository.cancel("xfer_1", now()).await.unwrap(), 2);
    let counts = repository.counts("xfer_1").await.unwrap();
    assert_eq!((counts.cancelled, counts.waiting), (2, 1));
    let left: Vec<String> = db
        .with_conn(|conn| query(conn, "SELECT id FROM jobs ORDER BY id", &[], |row| row.get(0)))
        .unwrap();
    assert_eq!(left, ["job_1", "job_other"]);
}

#[tokio::test]
async fn a_copy_is_durable_only_live_in_its_space_with_its_own_bytes_in_the_cloud() {
    use TransferItemStatus::Stored;
    let (_dir, db, repository) = repository(&[Stored; 6]).await;
    copy_with_blob(&db, 0, SPACE, "telegram", "sha_0");
    copy_with_blob(&db, 1, SPACE, "local", "sha_1");
    copy_with_blob(&db, 2, SPACE, "telegram", "other");
    copy_with_blob(&db, 3, "personal", "telegram", "sha_3");
    copy_with_blob(&db, 4, SPACE, "telegram", "sha_4");
    copy_with_blob(&db, 5, SPACE, "local", "sha_5");
    sql(
        &db,
        "INSERT INTO folders (id, name, created_at, updated_at, deleted_at, space_id) \
         VALUES ('gone', 'x', '2026-01-01', '2026-01-01', '2026-01-02', 'spc_a'); \
         INSERT INTO folders (id, name, parent_id, created_at, updated_at, space_id) \
         VALUES ('inside', 'x', 'gone', '2026-01-01', '2026-01-01', 'spc_a'); \
         UPDATE assets SET folder_id = 'inside' WHERE id = 'copy_4'",
    );
    job(&db, "up_1", "remote_upload", "failed", r#"{"blob_id": "blob_1"}"#);
    job(&db, "up_5", "remote_upload", "failed", r#"{"blob_id": "blob_5"}"#);
    job(&db, "up_5b", "remote_upload", "queued", r#"{"blob_id": "blob_5"}"#);

    let flags: Vec<(bool, bool, bool)> = repository
        .stored(10)
        .await
        .unwrap()
        .into_iter()
        .map(|copy| (copy.live, copy.in_cloud, copy.upload_failed))
        .collect();
    assert_eq!(
        flags,
        [
            (true, true, false),
            (true, false, true),
            (true, false, false),
            (false, true, false),
            (false, true, false),
            (true, false, false),
        ]
    );
}

#[tokio::test]
async fn trees_are_read_from_the_top_and_know_when_they_are_empty() {
    let (_dir, db, repository) = repository(&[]).await;
    sql(
        &db,
        "INSERT INTO folders (id, name, parent_id, created_at, updated_at, space_id) VALUES \
         ('root', 'Viaje', NULL, '2026-01-01', '2026-01-01', 'spc_a'), \
         ('b', 'Fotos', 'root', '2026-01-01', '2026-01-01', 'spc_a'), \
         ('a', 'Notas', 'b', '2026-01-01', '2026-01-01', 'spc_a')",
    );
    let tree = repository.tree(&["root".to_string()]).await.unwrap();
    assert_eq!(
        tree.iter().map(|folder| folder.id.as_str()).collect::<Vec<_>>(),
        ["root", "b", "a"]
    );
    assert!(repository.has_content("b").await.unwrap() && !repository.has_content("a").await.unwrap());
    let found = |space: &'static str, parent: Option<&'static str>| repository.find_child(space, parent, "Fotos");
    assert_eq!(found(SPACE, Some("root")).await.unwrap().as_deref(), Some("b"));
    assert_eq!(found(SPACE, None).await.unwrap(), None);
    assert_eq!(found("personal", Some("root")).await.unwrap(), None);
}

#[tokio::test]
async fn old_transfers_are_forgotten_whole_and_an_undo_is_finished() {
    use TransferItemStatus::{Done, Undone};
    let (_dir, _db, repository) = repository(&[Done]).await;
    repository.begin_undo("xfer_1", now()).await.unwrap();
    assert_eq!(repository.undoing().await.unwrap(), ["xfer_1"]);
    repository.advance(&item(0, Undone), &[Done], now()).await.unwrap();
    assert!(repository.undoing().await.unwrap().is_empty());
    assert_eq!(repository.unfinished().await.unwrap(), ["xfer_1"]);
    repository.finish("xfer_1", now()).await.unwrap();

    assert_eq!(repository.prune(now()).await.unwrap(), 0);
    assert_eq!(repository.prune(now() + Duration::seconds(1)).await.unwrap(), 1);
    assert!(repository.items("xfer_1").await.unwrap().is_empty());
}
