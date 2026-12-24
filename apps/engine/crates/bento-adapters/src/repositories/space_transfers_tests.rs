use chrono::Duration;

use super::*;
use crate::db::test_support::{migrated_database, now, query_plan};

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
    assert_eq!(repository.active_jobs().await.unwrap(), 3);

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
        .settleable("xfer_1", true, 10)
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
    let there_is_something_to_do: Vec<i64> = repository
        .settleable("xfer_1", false, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|copy| copy.item.idx)
        .collect();
    assert_eq!(
        there_is_something_to_do,
        [0, 1, 3, 4],
        "the others wait for their upload"
    );

    assert_eq!(repository.is_live("copy_0").await.unwrap(), Some(true));
    assert_eq!(
        repository.is_live("copy_4").await.unwrap(),
        Some(false),
        "its folder is in the trash"
    );
    assert_eq!(repository.is_live("nobody").await.unwrap(), None);
}

#[tokio::test]
async fn a_copy_tells_whether_this_person_or_somebody_else_added_it() {
    use TransferItemStatus::Stored;
    let (_dir, db, repository) = repository(&[Stored; 4]).await;
    for (idx, space) in [(0, "personal"), (1, SPACE), (2, SPACE), (3, SPACE)] {
        copy_with_blob(&db, idx, space, "telegram", &format!("sha_{idx}"));
    }
    sql(
        &db,
        "UPDATE assets SET added_by_user_id = 1 WHERE id = 'copy_1'; \
         UPDATE assets SET added_by_user_id = 2 WHERE id = 'copy_2'",
    );
    let authors = || async {
        let copies = repository.settleable("xfer_1", true, 10).await.unwrap();
        copies
            .iter()
            .map(|copy| (copy.own, copy.of_another_member))
            .collect::<Vec<_>>()
    };
    // Until this device knows whose account it is, nobody's name is this person's.
    assert_eq!(
        authors().await,
        [(true, false), (false, true), (false, true), (false, false)]
    );
    sql(
        &db,
        "INSERT INTO space_sync_state (space_id, key, value, updated_at) \
         VALUES ('personal', 'vault.layout', '{\"account_user_id\": 1}', '2026-01-01')",
    );
    assert_eq!(
        authors().await,
        [(true, false), (true, false), (false, true), (false, false)]
    );
}

#[tokio::test]
async fn copies_that_wait_do_not_hide_the_ones_that_are_ready() {
    use TransferItemStatus::Stored;
    let (_dir, db, repository) = repository(&[Stored; 12]).await;
    for idx in 0..12 {
        let backend = if idx < 10 { "local" } else { "telegram" };
        copy_with_blob(&db, idx, SPACE, backend, &format!("sha_{idx}"));
    }
    let ready = repository.settleable("xfer_1", false, 5).await.unwrap();
    assert_eq!(ready.iter().map(|copy| copy.item.idx).collect::<Vec<_>>(), [10, 11]);
}

#[tokio::test]
async fn transfers_with_copies_to_look_at_are_found_with_the_index_of_what_is_open() {
    use TransferItemStatus::{Done, Failed, Pending, Stored};
    for (status, error, waits) in [
        (Stored, None, true),
        (Failed, Some(SPACE_TRANSFER_UPLOAD_FAILED), true),
        (Failed, Some("disk_full"), false),
        (Pending, None, false),
        (Done, None, false),
    ] {
        let (_dir, _db, repository) = repository(&[Pending]).await;
        let mut found = item(0, status);
        found.error = error.map(str::to_owned);
        repository.advance(&found, &[Pending], now()).await.unwrap();
        let waiting = repository.waiting_for_copies().await.unwrap();
        assert_eq!(waiting.len() == 1, waits, "{status:?} {error:?}");
    }
    let (_dir, db) = migrated_database();
    for (sql, param) in [
        (
            waiting_for_copies_sql(),
            Value::Text(SPACE_TRANSFER_UPLOAD_FAILED.into()),
        ),
        (unattended_sql(), Value::Integer(10)),
    ] {
        let plan = query_plan(&db, &sql, &[param]);
        assert!(plan.contains("ix_space_transfer_items_open"), "{plan}");
    }
}

#[tokio::test]
async fn unfinished_transfers_are_listed_before_older_ones_are_left_out() {
    let (_dir, _db, repository) = repository(&[TransferItemStatus::Pending]).await;
    for n in 2..6 {
        let mut other = transfer();
        other.id = format!("xfer_{n}");
        other.created_at = now() + Duration::minutes(n);
        repository.create(&other, &[], &[]).await.unwrap();
        repository.finish(&other.id, now()).await.unwrap();
    }
    let ids: Vec<String> = repository
        .recent(3)
        .await
        .unwrap()
        .into_iter()
        .map(|transfer| transfer.id)
        .collect();
    assert_eq!(ids, ["xfer_5", "xfer_4", "xfer_1"]);
}

#[tokio::test]
async fn postponed_copies_wait_together_and_nothing_else_does() {
    let (_dir, db, repository) = repository(&[]).await;
    job(&db, "copy", "space_transfer", "queued", "{}");
    job(&db, "again", "space_transfer", "retrying", "{}");
    job(&db, "running", "space_transfer", "running", "{}");
    job(&db, "upload", "remote_upload", "queued", "{}");
    let until = now() + Duration::seconds(5);
    repository.postpone(until).await.unwrap();
    // What already waits longer still does.
    repository.postpone(now()).await.unwrap();
    let waiting: Vec<(String, String)> = db
        .with_conn(|conn| {
            query(
                conn,
                "SELECT id, run_after FROM jobs WHERE run_after IS NOT NULL ORDER BY id",
                &[],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap();
    let until = format_datetime(&until);
    assert_eq!(
        waiting,
        [("again".to_owned(), until.clone()), ("copy".to_owned(), until)]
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

/// More than a statement takes parameters (32,766).
#[tokio::test]
async fn a_transfer_of_a_whole_library_is_read_by_parts() {
    use TransferItemStatus::{Done, Pending};
    const COUNT: usize = 50_000;
    let mut statuses = vec![Done; COUNT];
    statuses[COUNT - 1] = Pending;
    let (_dir, db, repository) = repository(&statuses).await;
    assert_eq!(repository.counts("xfer_1").await.unwrap().total(), COUNT as i64);
    assert!(repository.is_open("xfer_1").await.unwrap());
    assert!(!repository.is_open("xfer_2").await.unwrap());
    let plan = query_plan(&db, &is_open_sql(), &[Value::Text("xfer_1".into())]);
    assert!(
        plan.contains("sqlite_autoindex_space_transfer_items") && !plan.contains("TEMP B-TREE"),
        "from the last item, without sorting: {plan}"
    );

    repository.finish("xfer_1", now()).await.unwrap();
    repository.begin_undo("xfer_1", now()).await.unwrap();
    assert!(!repository.is_open("xfer_1").await.unwrap(), "cancelled with the rest");
    let first = repository.to_put_back("xfer_1", 2).await.unwrap();
    assert_eq!(first.iter().map(|item| item.idx).collect::<Vec<_>>(), [0, 1]);

    copy_with_blob(&db, 0, SPACE, "local", "sha_0");
    copy_with_blob(&db, 1, "personal", "local", "sha_1");
    copy_with_blob(&db, 2, SPACE, "local", "sha_2");
    sql(&db, "UPDATE assets SET deleted_at = '2026-01-02' WHERE id = 'copy_2'");
    let mut ids = vec!["copy_1".to_string()];
    ids.extend((0..COUNT).map(|n| format!("missing_{n}")));
    ids.extend(["copy_2".to_string(), "copy_0".to_string()]);
    assert_eq!(
        repository.live_files(&ids).await.unwrap(),
        [
            ("copy_1".to_string(), "personal".to_string()),
            ("copy_0".to_string(), SPACE.to_string())
        ]
    );
}

#[tokio::test]
async fn an_undo_reopens_a_finished_transfer_until_everything_is_back() {
    use TransferItemStatus::{Done, Failed, Undone};
    let (_dir, _db, repository) = repository(&[Done, Failed]).await;
    let finished = |repository: &SQLiteSpaceTransferRepository| {
        let repository = repository.clone();
        async move { repository.get("xfer_1").await.unwrap().unwrap().finished_at }
    };
    repository.finish("xfer_1", now()).await.unwrap();
    repository.begin_undo("xfer_1", now()).await.unwrap();
    assert_eq!(finished(&repository).await, None);
    let left = repository.to_put_back("xfer_1", 10).await.unwrap();
    assert_eq!(left, [item(0, Done)], "the failed one left no copy");
    repository.advance(&item(0, Undone), &[Done], now()).await.unwrap();
    repository.finish("xfer_1", now()).await.unwrap();
    // Asked again, with nothing to put back.
    repository.begin_undo("xfer_1", now()).await.unwrap();
    assert_eq!(finished(&repository).await, Some(now()));
}
