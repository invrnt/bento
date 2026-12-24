//! Copies and moves between the personal space and a shared one through the real pipeline and dispatcher (contract
//! `api/shared-spaces-contract.md` § 7): one copy, never a lost original, whatever stops half way.

use std::sync::atomic::Ordering;

use bento_application::spaces::transfer::{StartTransferCommand, StartedTransfer, TransferView};
use bento_domain::assets::AssetMode;
use bento_domain::photo_time::CaptureSource;
use bento_domain::space_transfer::{TransferMode, TransferState};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::repositories::{AssetRepositoryPort, FolderRepositoryPort};

use super::two_spaces::{PHOTO, SPACE, library_with_space};
use super::*;
use bento_adapters::repositories::SQLiteFolderRepository;
use bento_application::drive::CreateFolderCommand;

fn command(mode: TransferMode, asset_ids: &[&str], target: &str) -> StartTransferCommand {
    StartTransferCommand {
        selection_id: None,
        asset_ids: asset_ids.iter().map(|id| id.to_string()).collect(),
        folder_ids: Vec::new(),
        target_space_id: target.to_owned(),
        target_folder_id: None,
        target_album_id: None,
        mode,
    }
}

impl Library {
    fn sql(&self, sql: &str) {
        let sql = sql.to_owned();
        self.components
            .session_factory
            .with_conn(move |conn| {
                conn.execute_batch(&sql)?;
                Ok(())
            })
            .unwrap();
    }

    fn number(&self, sql: &str) -> i64 {
        let sql = sql.to_owned();
        self.components
            .session_factory
            .with_conn(move |conn| Ok(conn.query_row(&sql, [], |row| row.get(0))?))
            .unwrap()
    }

    fn text(&self, sql: &str) -> String {
        let sql = sql.to_owned();
        self.components
            .session_factory
            .with_conn(move |conn| Ok(conn.query_row(&sql, [], |row| row.get(0))?))
            .unwrap()
    }

    async fn transfer(&self, command: StartTransferCommand) -> String {
        self.components.transfers.start(command).await.unwrap().transfer_id
    }

    async fn run_transfers(&self) -> usize {
        self.run_all(Some(HashSet::from([JobType::SpaceTransfer]))).await
    }

    async fn view(&self, transfer_id: &str) -> TransferView {
        self.components.transfers.get(transfer_id).await.unwrap()
    }

    /// `(state, copied, done, failed)`.
    async fn progress(&self, transfer_id: &str) -> (TransferState, i64, i64, i64) {
        let view = self.view(transfer_id).await;
        (view.state, view.counts.copied(), view.counts.done, view.counts.failed)
    }

    /// Live files of a space.
    fn live(&self, space_id: &str) -> i64 {
        self.number(&format!(
            "SELECT count(*) FROM assets WHERE space_id = '{space_id}' AND deleted_at IS NULL"
        ))
    }

    fn all(&self, space_id: &str) -> i64 {
        self.number(&format!("SELECT count(*) FROM assets WHERE space_id = '{space_id}'"))
    }

    async fn is_live(&self, asset_id: &str) -> bool {
        self.components.assets.get(asset_id).await.unwrap().is_some()
    }

    fn copy_id(&self, transfer_id: &str) -> String {
        self.text(&format!(
            "SELECT copy_asset_id FROM space_transfer_items WHERE transfer_id = '{transfer_id}' AND idx = 0"
        ))
    }

    async fn folder(&self, name: &str, parent_id: Option<&str>) -> String {
        self.components
            .drive
            .create_folder(CreateFolderCommand {
                name: name.to_owned(),
                parent_id: parent_id.map(str::to_owned),
                space_id: None,
            })
            .await
            .unwrap()
            .id
    }

    async fn ingest_into(&self, folder_id: &str, name: &str, content: &[u8]) -> String {
        let source = self.dir.path().join("incoming").join(name);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, content).unwrap();
        let mut file = UploadedAssetFile::new(&source, name);
        file.folder_id = Some(folder_id.to_owned());
        self.components.ingestion.upload_file(file).await.unwrap().asset.id
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_trashes_the_original_only_once_the_copy_is_in_the_cloud_of_the_space() {
    let (store, library) = library_with_space();
    let photo = library.ingest("playa.jpg", PHOTO).await.asset;
    library.run_uploads().await;
    library.sql(&format!(
        "UPDATE assets SET favorite = 1, rotation = 90, gps_lat = 4.6, gps_lon = -74.1, taken_at = '2020-05-01 15:00:00.000000', \
         taken_local = '2020-05-01T10:00:00', taken_offset_min = -300, taken_source = 'user' WHERE id = '{}'",
        photo.id
    ));

    let transfer = library.transfer(command(TransferMode::Move, &[&photo.id], SPACE)).await;
    assert_eq!(library.run_transfers().await, 1);
    assert_eq!(library.progress(&transfer).await, (TransferState::Running, 1, 0, 0));
    assert!(library.is_live(&photo.id).await, "the copy is only on this device");

    library.run_uploads().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 1, 1, 0));
    assert!(!library.is_live(&photo.id).await);
    let copy = library
        .components
        .assets
        .get(&library.copy_id(&transfer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((copy.space_id.as_str(), copy.filename.as_str()), (SPACE, "playa.jpg"));
    assert_eq!(copy.mode, AssetMode::Photos);
    assert!(copy.folder_id.is_some(), "placed by its date");
    assert_eq!(copy.metadata.taken_source, Some(CaptureSource::User));
    assert_eq!(copy.metadata.taken_offset_min, Some(-300));
    assert_eq!((copy.metadata.gps_lat, copy.metadata.gps_lon), (Some(4.6), Some(-74.1)));
    assert_eq!(copy.rotation, 90);
    assert!(!copy.favorite, "a favorite of one person is not one of everybody");
    let sent: Vec<BlobRef> = store
        .stored()
        .into_iter()
        .filter(|blob| blob.space_id == SPACE)
        .collect();
    assert_eq!(sent.len(), 1);

    // Both ways of an undo, as many times as asked.
    for _ in 0..2 {
        let view = library.components.transfers.undo(&transfer).await.unwrap();
        assert_eq!((view.state, view.undoable), (TransferState::Cancelled, false));
        assert!(library.is_live(&photo.id).await);
        assert_eq!(
            (library.live(SPACE), library.all(SPACE)),
            (0, 1),
            "the copy is in the trash"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_leaves_the_original_and_is_done_once_stored() {
    let (_, library) = library_with_space();
    let shared = library.add_to_space().await;
    let transfer = library
        .transfer(command(TransferMode::Copy, &[&shared], PERSONAL_SPACE_ID))
        .await;
    library.run_transfers().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 1, 1, 0));
    assert_eq!((library.live(PERSONAL_SPACE_ID), library.live(SPACE)), (1, 1));

    library.components.transfers.undo(&transfer).await.unwrap();
    assert_eq!((library.live(PERSONAL_SPACE_ID), library.live(SPACE)), (0, 1));
}

/// A process that stops anywhere: the item keeps the status it had then, and its job is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_process_never_leaves_two_copies_nor_loses_the_original() {
    for stopped_at in ["pending", "copying", "copied", "stored", "trashed"] {
        let (_, library) = library_with_space();
        let photo = library.ingest("playa.jpg", PHOTO).await.asset;
        let transfer = library.transfer(command(TransferMode::Move, &[&photo.id], SPACE)).await;
        let status = match stopped_at {
            "pending" | "copying" => stopped_at,
            "copied" => {
                library.run_transfers().await;
                "copying"
            }
            "stored" => {
                library.run_transfers().await;
                // The upload ended and the process stopped before it looked at the move.
                library.sql("UPDATE space_transfer_items SET status = 'cancelled'");
                library.run_uploads().await;
                "stored"
            }
            _ => {
                library.run_transfers().await;
                library.run_uploads().await;
                assert!(!library.is_live(&photo.id).await);
                "stored"
            }
        };
        let error = if stopped_at == "trashed" {
            "'trashing_original'"
        } else {
            "error"
        };
        library.sql(&format!(
            "UPDATE space_transfer_items SET status = '{status}', error = {error}; \
             UPDATE space_transfers SET finished_at = NULL; \
             DELETE FROM jobs WHERE type = 'space_transfer'"
        ));
        if stopped_at != "trashed" {
            assert!(library.is_live(&photo.id).await, "{stopped_at}");
        }

        library.components.transfers.settle().await.unwrap();
        library.run_transfers().await;
        library.run_uploads().await;
        library.components.transfers.settle().await.unwrap();

        assert_eq!(
            library.progress(&transfer).await,
            (TransferState::Completed, 1, 1, 0),
            "{stopped_at}"
        );
        assert_eq!((library.live(SPACE), library.all(SPACE)), (1, 1), "{stopped_at}");
        assert!(!library.is_live(&photo.id).await, "{stopped_at}");
        assert_eq!(library.all(PERSONAL_SPACE_ID), 1, "{stopped_at}: in the trash");
        let copy = library.latest(&library.copy_id(&transfer), BlobKind::Original).await;
        assert_eq!(copy.backend, StorageBackend::Telegram, "{stopped_at}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_stops_what_has_not_started() {
    let (_, library) = library_with_space();
    let first = library.ingest("a.txt", b"alpha").await.asset.id;
    let second = library.ingest("b.txt", b"beta").await.asset.id;
    let transfer = library
        .transfer(command(TransferMode::Move, &[&first, &second], SPACE))
        .await;
    // The first one was already copied.
    library.sql(
        "UPDATE jobs SET run_after = '2999-01-01 00:00:00.000000' \
         WHERE type = 'space_transfer' AND json_extract(payload, '$.idx') = 1",
    );
    library.run_transfers().await;

    let view = library.components.transfers.cancel(&transfer).await.unwrap();
    assert_eq!((view.state, view.counts.cancelled), (TransferState::Running, 1));
    library.run_uploads().await;
    library.components.transfers.settle().await.unwrap();
    assert_eq!(library.run_transfers().await, 0);
    let view = library.view(&transfer).await;
    assert_eq!((view.state, view.counts.done), (TransferState::Cancelled, 1));
    assert!(!library.is_live(&first).await && library.is_live(&second).await);
    assert_eq!(library.all(SPACE), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_space_that_ends_midway_leaves_every_original() {
    let (_, library) = library_with_space();
    let copied = library.ingest("a.txt", b"alpha").await.asset.id;
    let waiting = library.ingest("b.txt", b"beta").await.asset.id;
    let first = library.transfer(command(TransferMode::Move, &[&copied], SPACE)).await;
    library.run_transfers().await;
    let second = library.transfer(command(TransferMode::Move, &[&waiting], SPACE)).await;

    library.family.ended.store(true, Ordering::SeqCst);
    library.run_transfers().await;
    library.run_uploads().await;
    library.components.transfers.settle().await.unwrap();
    for transfer in [&first, &second] {
        let view = library.view(transfer).await;
        assert_eq!(view.state, TransferState::Failed);
        assert_eq!(view.failures[0].error.as_deref(), Some("space_not_found"));
    }
    assert!(library.is_live(&copied).await && library.is_live(&waiting).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_the_space_already_has_is_the_copy() {
    let (_, library) = library_with_space();
    let shared = library.add_to_space().await;
    let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
    let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    assert_eq!(library.copy_id(&transfer), shared);
    assert!(library.is_live(&mine).await, "that one has not left this device either");
    library.run_uploads().await;
    assert!(!library.is_live(&mine).await);
    assert_eq!(library.all(SPACE), 1);

    library.components.transfers.undo(&transfer).await.unwrap();
    assert!(library.is_live(&mine).await);
    assert!(library.is_live(&shared).await, "it was there before");
}

/// The hash of that copy is the word of whoever added it: a move reads the bytes before it lets the original go.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_somebody_else_added_is_read_before_the_original_goes() {
    let mut other_bytes = PHOTO.to_vec();
    other_bytes[0] ^= 1;
    for (content, same) in [(PHOTO.to_vec(), true), (other_bytes, false), (b"short".to_vec(), false)] {
        let (store, library) = library_with_space();
        let shared = library.add_to_space().await;
        library.run_uploads().await;
        let blob = library.latest(&shared, BlobKind::Original).await;
        assert_eq!(blob.backend, StorageBackend::Telegram);
        store.replace(&blob.id, &content);
        library.sql(&format!(
            "UPDATE assets SET added_by_user_id = 200 WHERE id = '{shared}'"
        ));
        let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;

        let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
        library.run_transfers().await;

        assert_eq!(library.copy_id(&transfer), shared);
        assert_eq!(store.downloads(), [blob.id]);
        assert_eq!(library.is_live(&mine).await, !same);
        assert!(library.is_live(&shared).await);
        let view = library.view(&transfer).await;
        if same {
            assert_eq!(view.state, TransferState::Completed);
        } else {
            assert_eq!(view.state, TransferState::Failed);
            assert_eq!(
                view.failures[0].error.as_deref(),
                Some("space_transfer_copy_unverified")
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_waits_for_the_file_of_somebody_else_and_then_reads_it() {
    let (store, library) = library_with_space();
    let shared = library.add_to_space().await;
    library.run_uploads().await;
    let blob = library.latest(&shared, BlobKind::Original).await;
    // Their item is here, and its file is not yet.
    library.sql(&format!(
        "UPDATE assets SET added_by_user_id = 200 WHERE id = '{shared}'; \
         UPDATE blob_refs SET asset_id = NULL WHERE asset_id = '{shared}'"
    ));
    let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
    let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    library.components.transfers.settle().await.unwrap();
    assert_eq!(library.progress(&transfer).await, (TransferState::Running, 1, 0, 0));
    assert!(library.is_live(&mine).await);

    library.sql(&format!(
        "UPDATE blob_refs SET asset_id = '{shared}' WHERE id = '{}'",
        blob.id
    ));
    library.components.transfers.settle().await.unwrap();
    assert!(library.is_live(&mine).await, "nobody read it yet");
    library.run_transfers().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 1, 1, 0));
    assert!(!library.is_live(&mine).await);
    assert_eq!(store.downloads(), [blob.id]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_in_the_trash_of_the_space_comes_back() {
    let (_, library) = library_with_space();
    let shared = library.add_to_space().await;
    library.run_uploads().await;
    library.components.files.delete_asset(&shared).await.unwrap();
    let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
    let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 1, 1, 0));
    assert!(library.is_live(&shared).await && !library.is_live(&mine).await);

    library.components.transfers.undo(&transfer).await.unwrap();
    assert!(!library.is_live(&shared).await && library.is_live(&mine).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn somebody_trashing_the_copy_keeps_the_original() {
    let (_, library) = library_with_space();
    let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
    let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    let copy = library.copy_id(&transfer);
    library.components.files.delete_asset(&copy).await.unwrap();
    library.components.transfers.settle().await.unwrap();
    let view = library.view(&transfer).await;
    assert_eq!(view.failures[0].error.as_deref(), Some("space_transfer_copy_gone"));
    assert!(library.is_live(&mine).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_that_is_given_up_keeps_the_original_until_a_retry_gets_through() {
    let (store, library) = library_with_space();
    let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
    library.run_uploads().await;
    let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    let waiting = library
        .upload_jobs()
        .await
        .into_iter()
        .find(|job| job.status == JobStatus::Queued)
        .unwrap();
    library.sql(&format!(
        "UPDATE jobs SET attempts = max_attempts - 1 WHERE id = '{}'",
        waiting.id
    ));
    store.fail_next(Some(DomainError::simple("upload_rejected", "upload rejected")));
    library.run_uploads().await;
    library.components.transfers.settle().await.unwrap();
    let view = library.view(&transfer).await;
    assert_eq!(view.state, TransferState::Failed);
    assert_eq!(view.failures[0].error.as_deref(), Some("space_transfer_upload_failed"));
    assert!(library.is_live(&mine).await);

    let failed = library
        .upload_jobs()
        .await
        .into_iter()
        .find(|job| job.status == JobStatus::Failed)
        .unwrap();
    JobsUseCases::new(library.components.jobs.clone(), library.components.clock.clone())
        .retry_failed_job(&failed.id)
        .await
        .unwrap();
    library.run_uploads().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 1, 1, 0));
    assert!(!library.is_live(&mine).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_original_that_is_only_in_the_cloud_is_downloaded_and_not_kept() {
    let (store, library) = library_with_space();
    let mine = library.ingest("playa.jpg", PHOTO).await;
    let local = library.components.local_resolver.resolve(&local_blob(&mine)).unwrap();
    library.run_uploads().await;
    std::fs::remove_file(local).unwrap();
    // What a killed process left there.
    let temp = library.components.data_dir.join("cache/transfers");
    std::fs::create_dir_all(&temp).unwrap();
    std::fs::write(temp.join("old.original"), b"half").unwrap();

    let transfer = library
        .transfer(command(TransferMode::Copy, &[&mine.asset.id], SPACE))
        .await;
    library.run_transfers().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 1, 1, 0));
    assert_eq!(store.downloads().len(), 1);
    assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
    let opened = library
        .components
        .content
        .materialize_original(&library.copy_id(&transfer))
        .await
        .unwrap();
    assert_eq!(std::fs::read(opened).unwrap(), PHOTO);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_moved_folder_keeps_its_tree_and_an_undo_brings_it_back() {
    let (_, library) = library_with_space();
    let trip = library.folder("Viaje", None).await;
    let bills = library.folder("Facturas", Some(&trip)).await;
    let empty = library.folder("Vacía", Some(&trip)).await;
    let ticket = library.ingest_into(&trip, "tiquete.txt", b"alpha").await;
    let hotel = library.ingest_into(&bills, "hotel.txt", b"beta").await;

    let started = library
        .components
        .transfers
        .start(StartTransferCommand {
            // The nested one goes with the first.
            folder_ids: vec![trip.clone(), bills.clone()],
            ..command(TransferMode::Move, &[&ticket], SPACE)
        })
        .await
        .unwrap();
    assert_eq!(started.accepted, 2, "a file named twice is copied once");
    library.run_transfers().await;
    library.run_uploads().await;
    assert_eq!(
        library.progress(&started.transfer_id).await,
        (TransferState::Completed, 2, 2, 0)
    );
    let tree = "SELECT group_concat(line, ' ') FROM (SELECT coalesce(p.name, '') || '/' || f.name AS line FROM folders f \
                LEFT JOIN folders p ON p.id = f.parent_id WHERE f.space_id = 'SPACE' AND f.deleted_at IS NULL ORDER BY line)"
        .replace("SPACE", SPACE);
    assert_eq!(library.text(&tree), "/Viaje Viaje/Facturas Viaje/Vacía");
    let place = library.text(&format!(
        "SELECT f.name FROM assets a JOIN folders f ON f.id = a.folder_id WHERE a.space_id = '{SPACE}' \
         AND a.filename = 'hotel.txt'"
    ));
    assert_eq!(place, "Facturas");
    let folders = SQLiteFolderRepository::new(library.components.session_factory.clone());
    for folder in [&trip, &bills, &empty] {
        assert!(folders.get(folder).await.unwrap().is_none(), "nothing is left in it");
    }

    library.components.transfers.undo(&started.transfer_id).await.unwrap();
    for folder in [&trip, &bills, &empty] {
        assert!(folders.get(folder).await.unwrap().is_some());
    }
    let hotel = library.components.assets.get(&hotel).await.unwrap().unwrap();
    assert_eq!(hotel.folder_id.as_deref(), Some(bills.as_str()));
    assert_eq!(library.live(SPACE), 0);
    assert_eq!(
        library.number(&format!(
            "SELECT count(*) FROM folders WHERE space_id = '{SPACE}' AND deleted_at IS NULL"
        )),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_cannot_be_transferred_is_refused_before_anything_happens() {
    let (_, library) = library_with_space();
    let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
    let theirs = library.add_to_space().await;
    let refused = async |command: StartTransferCommand| {
        let error = library.components.transfers.start(command).await.unwrap_err();
        let reason = error.details.get("reason").and_then(Value::as_str).unwrap_or_default();
        format!("{} {reason}", error.code)
    };
    let copy = |ids: &[&str], target: &str| command(TransferMode::Copy, ids, target);
    assert_eq!(refused(copy(&[], SPACE)).await, "validation_failed nothing_selected");
    assert_eq!(
        refused(copy(&[&mine], PERSONAL_SPACE_ID)).await,
        "validation_failed same_space"
    );
    assert_eq!(
        refused(copy(&[&mine, &theirs], SPACE)).await.trim(),
        "space_mismatch",
        "one source space"
    );
    assert_eq!(refused(copy(&["nope"], SPACE)).await.trim(), "asset_not_found");
    assert_eq!(refused(copy(&[&mine], "spc_other")).await.trim(), "space_not_found");
    let many: Vec<String> = (0..2001).map(|n| format!("asset_{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(refused(copy(&many, SPACE)).await, "validation_failed too_many_ids");

    library.family.locked.store(true, Ordering::SeqCst);
    assert_eq!(refused(copy(&[&mine], SPACE)).await.trim(), "space_not_ready");
    assert_eq!(
        refused(command(TransferMode::Move, &[&theirs], PERSONAL_SPACE_ID))
            .await
            .trim(),
        "space_not_ready",
        "a move trashes there"
    );
    library.transfer(copy(&[&theirs], PERSONAL_SPACE_ID)).await;
    library.family.ended.store(true, Ordering::SeqCst);
    assert_eq!(
        refused(copy(&[&theirs], PERSONAL_SPACE_ID)).await.trim(),
        "space_not_found"
    );
    assert_eq!(library.number("SELECT count(*) FROM space_transfers"), 1);
}

impl Library {
    /// A prepared original of `bytes` that has not reached the cloud yet.
    fn stage(&self, bytes: i64) {
        self.sql(&format!(
            "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, created_at, updated_at) \
             VALUES ('staged', 'remote_upload', 'queued', 2, \
             '{{\"blob_id\": \"other\", \"kind\": \"original\", \"size_bytes\": {bytes}}}', 0, 5, '2026-01-01', '2026-01-01')"
        ));
    }

    fn unstage(&self) {
        self.sql(
            "DELETE FROM jobs WHERE id = 'staged'; UPDATE jobs SET run_after = NULL WHERE type = 'space_transfer'",
        );
    }

    /// `(status, created)` of the first item.
    fn item(&self) -> (String, bool) {
        (
            self.text("SELECT status FROM space_transfer_items WHERE idx = 0"),
            self.number("SELECT created FROM space_transfer_items WHERE idx = 0") == 1,
        )
    }

    /// `(jobs that will run, attempts they spent, how many wait)`.
    fn copy_jobs(&self) -> (i64, i64, i64) {
        let of = |what: &str| {
            self.number(&format!(
                "SELECT {what} FROM jobs WHERE type = 'space_transfer' AND status IN ('queued', 'retrying')"
            ))
        };
        (of("count(*)"), of("coalesce(sum(attempts), 0)"), of("count(run_after)"))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_big_transfer_waits_while_the_uploads_fill_what_they_may_take() {
    let (_, library) = library_with_space();
    let first = library.ingest("a.txt", b"alpha").await.asset.id;
    let second = library.ingest("b.txt", b"beta").await.asset.id;
    let transfer = library
        .transfer(command(TransferMode::Copy, &[&first, &second], SPACE))
        .await;
    library.stage(1 << 50);
    assert_eq!(library.run_transfers().await, 1, "one finds out, and all of them wait");
    assert_eq!(library.copy_jobs(), (2, 0, 2));
    assert_eq!(library.progress(&transfer).await, (TransferState::Running, 0, 0, 0));

    library.unstage();
    library.run_transfers().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 2, 2, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_disk_is_only_final_when_no_upload_will_free_it() {
    let (_, library) = library_with_space();
    let mine = library.ingest("playa.jpg", PHOTO).await;
    let local = library.components.local_resolver.resolve(&local_blob(&mine)).unwrap();
    library.run_uploads().await;
    std::fs::remove_file(local).unwrap();
    library.sql(&format!(
        "UPDATE blob_refs SET size_bytes = {} WHERE asset_id = '{}'",
        1_i64 << 60,
        mine.asset.id
    ));
    let transfer = library
        .transfer(command(TransferMode::Move, &[&mine.asset.id], SPACE))
        .await;
    library.stage(1);
    library.run_transfers().await;
    assert_eq!(library.copy_jobs(), (1, 0, 1));
    assert_eq!(
        library.item(),
        ("pending".to_owned(), false),
        "a cancel can still stop it"
    );

    library.unstage();
    library.run_transfers().await;
    let view = library.view(&transfer).await;
    assert_eq!((view.state, view.undoable), (TransferState::Failed, false));
    assert_eq!(view.failures[0].error.as_deref(), Some("disk_full"));
    assert!(library.is_live(&mine.asset.id).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_spends_no_attempts_while_the_cloud_is_out_of_reach() {
    let (store, library) = library_with_space();
    let mine = library.ingest("playa.jpg", PHOTO).await;
    let local = library.components.local_resolver.resolve(&local_blob(&mine)).unwrap();
    library.run_uploads().await;
    std::fs::remove_file(local).unwrap();
    let transfer = library
        .transfer(command(TransferMode::Move, &[&mine.asset.id], SPACE))
        .await;
    library.switch.set(None);
    for _ in 0..8 {
        library.unstage();
        assert_eq!(library.run_transfers().await, 1);
        assert_eq!(library.copy_jobs(), (1, 0, 1));
    }
    assert_eq!(library.item(), ("pending".to_owned(), false));

    library.switch.set(Some(store));
    library.unstage();
    library.run_transfers().await;
    library.run_uploads().await;
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 1, 1, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_photos_are_backed_up_before_a_transfer_goes_on() {
    let (_, library) = library_with_space();
    let mine = library.ingest("a.txt", b"alpha").await.asset.id;
    library.transfer(command(TransferMode::Copy, &[&mine], SPACE)).await;
    let transfers = library.number("SELECT min(priority) FROM jobs WHERE type = 'space_transfer'");
    library
        .components
        .backup
        .add_source(library.dir.path().to_str().unwrap(), None, None, false, None)
        .await
        .unwrap();
    let scans = library.number("SELECT max(priority) FROM jobs WHERE type = 'backup_scan'");
    let uploads = library.number("SELECT max(priority) FROM jobs WHERE type = 'remote_upload'");
    assert!(
        transfers > scans && transfers > uploads,
        "{transfers} {scans} {uploads}"
    );
}

/// Private photos sent to the space by mistake and undone while their copies wait: they never leave this device.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_queued_uploads_of_an_undone_transfer_never_reach_the_space() {
    for mode in [TransferMode::Copy, TransferMode::Move] {
        let (store, library) = library_with_space();
        let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
        library.run_uploads().await;
        let transfer = library.transfer(command(mode, &[&mine], SPACE)).await;
        library.run_transfers().await;
        let copy = library.copy_id(&transfer);
        library.components.transfers.undo(&transfer).await.unwrap();

        library.run_uploads().await;
        assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 0, "{mode:?}");
        library.run_uploads().await;
        assert!(store.stored().iter().all(|blob| blob.space_id != SPACE), "{mode:?}");
        assert!(
            library.is_live(&mine).await && !library.is_live(&copy).await,
            "{mode:?}"
        );

        // Taken out of the trash on purpose, it is a file like any other.
        library
            .components
            .trash
            .restore(std::slice::from_ref(&copy))
            .await
            .unwrap();
        assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 1, "{mode:?}");
        library.run_uploads().await;
        let sent = library.latest(&copy, BlobKind::Original).await;
        assert_eq!(
            (sent.backend, sent.space_id.as_str()),
            (StorageBackend::Telegram, SPACE)
        );
    }
}

/// An undo that stopped after it was asked for, before it reached the copies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_uploaded_while_an_undo_is_under_way() {
    let (store, library) = library_with_space();
    let mine = library.ingest("a.txt", b"alpha").await.asset.id;
    let kept = library.ingest("playa.jpg", PHOTO).await.asset.id;
    library.run_uploads().await;
    // The space had the photo, and it waits to go up for its own reasons.
    let shared = library.add_to_space().await;
    let transfer = library
        .transfer(command(TransferMode::Copy, &[&mine, &kept], SPACE))
        .await;
    library.run_transfers().await;
    library.sql("UPDATE space_transfers SET undone_at = '2026-01-01 00:00:00.000000', finished_at = NULL");

    library.run_uploads().await;
    library.components.pipeline.backfill(500).await.unwrap();
    library.run_uploads().await;
    let sent: Vec<Option<String>> = store
        .stored()
        .into_iter()
        .filter(|blob| blob.space_id == SPACE)
        .map(|blob| blob.asset_id)
        .collect();
    assert_eq!(sent, [Some(shared.clone())], "only what was there before");

    library.components.transfers.settle().await.unwrap();
    assert_eq!(library.view(&transfer).await.state, TransferState::Cancelled);
    assert!(library.is_live(&shared).await);
    assert_eq!((library.live(SPACE), library.all(SPACE)), (1, 2));
    assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 0);
}

/// The copy is the only one left out of the trash: the undo keeps it, and it goes up after all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_that_an_undo_keeps_is_uploaded() {
    let (_, library) = library_with_space();
    let mine = library.ingest("a.txt", b"alpha").await.asset.id;
    let transfer = library.transfer(command(TransferMode::Copy, &[&mine], SPACE)).await;
    library.run_transfers().await;
    let copy = library.copy_id(&transfer);
    library.sql("UPDATE space_transfers SET undone_at = '2026-01-01 00:00:00.000000', finished_at = NULL");
    library.run_uploads().await;
    assert_eq!(
        library.latest(&copy, BlobKind::Original).await.backend,
        StorageBackend::Local
    );

    library.components.files.delete_asset(&mine).await.unwrap();
    library.components.transfers.settle().await.unwrap();
    assert!(library.is_live(&copy).await);
    assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 1);
    library.run_uploads().await;
    assert_eq!(
        library.latest(&copy, BlobKind::Original).await.backend,
        StorageBackend::Telegram
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_in_flight_when_it_is_undone_ends_in_the_trash_of_the_space() {
    let (store, library) = library_with_space();
    let mine = library.ingest("playa.jpg", PHOTO).await.asset.id;
    library.run_uploads().await;
    let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    let copy = library.copy_id(&transfer);

    let held = store.hold_next();
    let (_, view) = tokio::join!(library.run_uploads(), async {
        held.started.notified().await;
        let view = library.components.transfers.undo(&transfer).await.unwrap();
        held.release.notify_one();
        view
    });
    assert_eq!(view.state, TransferState::Cancelled);
    library.components.transfers.settle().await.unwrap();
    assert!(library.is_live(&mine).await && !library.is_live(&copy).await);
    // What went up is known here, so emptying the trash deletes it from Telegram too.
    let sent = library.latest(&copy, BlobKind::Original).await;
    assert_eq!(
        (sent.backend, sent.space_id.as_str()),
        (StorageBackend::Telegram, SPACE)
    );
    assert_eq!(library.all(SPACE), 1);
}

/// The process stopped after the original went to the trash and before that was written down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undo_after_a_crash_brings_the_original_back() {
    for folder_too in [false, true] {
        let (_, library) = library_with_space();
        let trip = library.folder("Viaje", None).await;
        let mine = library.ingest_into(&trip, "a.txt", b"alpha").await;
        let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
        library.run_transfers().await;
        library.run_uploads().await;
        assert!(!library.is_live(&mine).await);
        library.sql(
            "UPDATE space_transfer_items SET status = 'stored', error = 'trashing_original'; \
             UPDATE space_transfers SET finished_at = NULL",
        );
        if folder_too {
            library.components.drive.delete_folder(&trip).await.unwrap();
        }
        let view = library.components.transfers.undo(&transfer).await.unwrap();
        assert_eq!(view.state, TransferState::Cancelled);
        assert!(library.is_live(&mine).await);
        assert_eq!((library.live(SPACE), library.all(SPACE)), (0, 1));
    }
}

/// It stopped there too, and before it starts again somebody trashes the copy: the original is the one that stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_trashed_after_a_crash_brings_the_original_back() {
    let (_, library) = library_with_space();
    let mine = library.ingest("a.txt", b"alpha").await.asset.id;
    let transfer = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    library.run_uploads().await;
    library.sql(
        "UPDATE space_transfer_items SET status = 'stored', error = 'trashing_original'; \
         UPDATE space_transfers SET finished_at = NULL",
    );
    let copy = library.copy_id(&transfer);
    library.components.files.delete_asset(&copy).await.unwrap();
    library.components.transfers.settle().await.unwrap();
    let view = library.view(&transfer).await;
    assert_eq!(view.failures[0].error.as_deref(), Some("space_transfer_copy_gone"));
    assert!(library.is_live(&mine).await);
}

/// The person sends the folder of the original to the trash: the copy is the only one out of it, and an undo keeps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undo_never_leaves_both_in_the_trash() {
    for (mode, uploaded) in [(TransferMode::Move, false), (TransferMode::Copy, true)] {
        let (_, library) = library_with_space();
        let trip = library.folder("Viaje", None).await;
        let mine = library.ingest_into(&trip, "a.txt", b"alpha").await;
        let transfer = library.transfer(command(mode, &[&mine], SPACE)).await;
        library.run_transfers().await;
        if uploaded {
            library.run_uploads().await;
        }
        library.components.drive.delete_folder(&trip).await.unwrap();
        let view = library.components.transfers.undo(&transfer).await.unwrap();
        assert_eq!(view.failures[0].error.as_deref(), Some("asset_not_found"));
        assert!(!view.undoable);
        assert_eq!(library.live(SPACE), 1, "{mode:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_move_that_left_its_copy_can_be_undone_and_is_listed() {
    let (_, library) = library_with_space();
    let mine = library.ingest("a.txt", b"alpha").await.asset.id;
    let other = library.ingest("b.txt", b"beta").await.asset.id;
    let failed = library.transfer(command(TransferMode::Move, &[&mine], SPACE)).await;
    library.run_transfers().await;
    library.sql(
        "UPDATE jobs SET status = 'failed' WHERE type = 'remote_upload'; \
         UPDATE space_transfers SET created_at = '2026-01-01 00:00:00.000000'",
    );
    library.components.transfers.settle().await.unwrap();
    let running = library.transfer(command(TransferMode::Copy, &[&other], SPACE)).await;

    let listed = library.components.transfers.list().await.unwrap();
    let ids: Vec<&str> = listed.iter().map(|view| view.transfer.id.as_str()).collect();
    assert_eq!(ids, [running.as_str(), failed.as_str()], "newest first");
    assert_eq!((listed[1].state, listed[1].undoable), (TransferState::Failed, true));

    library.components.transfers.undo(&failed).await.unwrap();
    assert!(library.is_live(&mine).await);
    assert_eq!(library.live(SPACE), 0);
    let listed = library.components.transfers.list().await.unwrap();
    assert_eq!(listed.len(), 1, "nothing is left to do with that one");
}

impl Library {
    /// As `POST /photos/selection` leaves it.
    fn select(&self, asset_ids: &[String]) -> String {
        self.components.selections.create(asset_ids).unwrap().id
    }

    async fn start_selection(
        &self,
        mode: TransferMode,
        selection_id: &str,
        target: &str,
    ) -> Result<StartedTransfer, DomainError> {
        let command = StartTransferCommand {
            selection_id: Some(selection_id.to_owned()),
            ..command(mode, &[], target)
        };
        self.components.transfers.start(command).await
    }

    /// `count` files that are only rows of the catalog, `{prefix}_0` and on.
    fn rows(&self, prefix: &str, space_id: &str, count: usize) -> Vec<String> {
        let at = "'2026-01-01 00:00:00.000000'";
        self.sql(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i + 1 < {count}) \
             INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
             processing_state, created_at, updated_at, space_id) SELECT '{prefix}_' || i, 'pdf', 'drive', \
             '{prefix}_' || i || '.pdf', 'a.pdf', 'application/pdf', 3, printf('%064x', i), 'indexed', {at}, {at}, \
             '{space_id}' FROM n"
        ));
        (0..count).map(|n| format!("{prefix}_{n}")).collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_selection_is_taken_from_its_space_as_it_is_when_the_transfer_starts() {
    let (_, library) = library_with_space();
    let mut ids = Vec::new();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        ids.push(library.ingest(name, name.as_bytes()).await.asset.id);
    }
    // `d` was left out of it, and `b` goes to the trash before the transfer.
    let selection = library.select(&ids[..3]);
    library.components.files.delete_asset(&ids[1]).await.unwrap();
    let started = library
        .start_selection(TransferMode::Move, &selection, SPACE)
        .await
        .unwrap();
    assert_eq!(started.accepted, 2);
    assert_eq!(
        library.view(&started.transfer_id).await.transfer.source_space_id,
        PERSONAL_SPACE_ID
    );
    // What happens to the selection afterwards changes nothing.
    for n in 0..40 {
        library.select(&[format!("other_{n}")]);
    }
    library.run_transfers().await;
    library.run_uploads().await;
    assert_eq!(
        library.progress(&started.transfer_id).await,
        (TransferState::Completed, 2, 2, 0)
    );
    assert!(!library.is_live(&ids[0]).await && !library.is_live(&ids[2]).await);
    assert!(library.is_live(&ids[3]).await, "nobody chose it");
    assert_eq!(library.live(SPACE), 2);

    library.components.transfers.undo(&started.transfer_id).await.unwrap();
    assert!(library.is_live(&ids[0]).await && library.is_live(&ids[2]).await);
    assert!(!library.is_live(&ids[1]).await, "somebody else trashed that one");
    assert_eq!(library.live(SPACE), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_selection_of_a_shared_space_comes_from_it() {
    let (_, library) = library_with_space();
    let theirs = library.add_to_space().await;
    let trip = library.folder("Viaje", None).await;
    let selection = library.select(std::slice::from_ref(&theirs));
    let refused = async |command: StartTransferCommand| {
        let error = library.components.transfers.start(command).await.unwrap_err();
        let reason = error.details.get("reason").and_then(Value::as_str).unwrap_or_default();
        format!("{} {reason}", error.code)
    };
    let of = |selection_id: &str, target: &str| StartTransferCommand {
        selection_id: Some(selection_id.to_owned()),
        ..command(TransferMode::Copy, &[], target)
    };
    assert_eq!(refused(of(&selection, SPACE)).await, "validation_failed same_space");
    let mixed = StartTransferCommand {
        folder_ids: vec![trip],
        ..of(&selection, PERSONAL_SPACE_ID)
    };
    assert_eq!(refused(mixed).await.trim(), "space_mismatch");
    let both = StartTransferCommand {
        asset_ids: vec![theirs.clone()],
        ..of(&selection, PERSONAL_SPACE_ID)
    };
    assert_eq!(refused(both).await, "validation_failed selection_and_ids");
    assert_eq!(refused(of("sel_nope", SPACE)).await.trim(), "selection_not_found");
    let gone = library.select(&["gone".to_owned()]);
    assert_eq!(refused(of(&gone, SPACE)).await, "validation_failed nothing_selected");
    let many: Vec<String> = (0..50_001).map(|n| format!("asset_{n}")).collect();
    let many = library.select(&many);
    assert_eq!(refused(of(&many, SPACE)).await, "validation_failed too_many_items");
    assert_eq!(library.number("SELECT count(*) FROM space_transfers"), 0);

    let started = library
        .start_selection(TransferMode::Copy, &selection, PERSONAL_SPACE_ID)
        .await
        .unwrap();
    library.run_transfers().await;
    let view = library.view(&started.transfer_id).await;
    assert_eq!(
        (view.state, view.transfer.source_space_id.as_str()),
        (TransferState::Completed, SPACE)
    );
    assert_eq!((library.live(PERSONAL_SPACE_ID), library.live(SPACE)), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_transfer_is_queued_and_undone_by_parts() {
    let (_, library) = library_with_space();
    let originals = library.rows("mine", PERSONAL_SPACE_ID, 2_100);
    let selection = library.select(&originals);
    let started = library
        .start_selection(TransferMode::Copy, &selection, SPACE)
        .await
        .unwrap();
    let transfer = started.transfer_id;
    let transfers = &library.components.transfers;
    assert_eq!(started.accepted, 2_100);
    assert_eq!(library.copy_jobs(), (2_000, 0, 0));
    transfers.settle().await.unwrap();
    assert_eq!(library.copy_jobs(), (2_000, 0, 0), "the queue is full");

    let done = "UPDATE jobs SET status = 'succeeded' WHERE type = 'space_transfer'";
    library.sql(&format!(
        "{done}; UPDATE space_transfer_items SET status = 'done' WHERE idx < 2000"
    ));
    transfers.settle().await.unwrap();
    assert_eq!(library.copy_jobs(), (100, 0, 0), "the rest, once");
    assert_eq!(
        library.progress(&transfer).await,
        (TransferState::Running, 2_000, 2_000, 0)
    );

    // The space already had the first ones; the last 100 are copies of this transfer.
    library.rows("copy", SPACE, 100);
    library.sql(&format!(
        "{done}; UPDATE space_transfer_items SET status = 'done', created = 1, \
         copy_asset_id = 'copy_' || (idx - 2000) WHERE idx >= 2000"
    ));
    transfers.settle().await.unwrap();
    let view = library.view(&transfer).await;
    assert_eq!((view.state, view.counts.done), (TransferState::Completed, 2_100));
    assert!(view.transfer.finished_at.is_some());

    let view = transfers.undo(&transfer).await.unwrap();
    assert_eq!((view.state, view.counts.undone), (TransferState::Running, 2_000));
    assert_eq!(view.transfer.finished_at, None);
    assert_eq!(library.live(SPACE), 100);
    transfers.settle().await.unwrap();
    let view = library.view(&transfer).await;
    assert_eq!((view.state, view.counts.undone), (TransferState::Cancelled, 2_100));
    assert!(view.transfer.finished_at.is_some());
    assert_eq!((library.live(PERSONAL_SPACE_ID), library.live(SPACE)), (2_100, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_items_are_queued_as_the_others_end() {
    let (_, library) = library_with_space();
    let first = library.ingest("a.txt", b"alpha").await.asset.id;
    let second = library.ingest("b.txt", b"beta").await.asset.id;
    let transfer = library
        .transfer(command(TransferMode::Copy, &[&first, &second], SPACE))
        .await;
    // As if its turn had not come.
    library.sql("DELETE FROM jobs WHERE type = 'space_transfer' AND json_extract(payload, '$.idx') = 1");
    assert_eq!(library.run_transfers().await, 2);
    assert_eq!(library.progress(&transfer).await, (TransferState::Completed, 2, 2, 0));
}
