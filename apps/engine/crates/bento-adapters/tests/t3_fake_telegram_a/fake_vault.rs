use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use bento_adapters::fake_telegram::{DocumentUpload, PostMessageOptions};
use bento_domain::sync::{SYNC_MESSAGE_EDITED, SyncMessageKind};
use bento_domain::telegram::{RemotePart, TelegramMediaKind};
use bento_domain::vault::{CHAT_FOLDER_TITLE, VaultChannelRole, VaultLayout, channel_about, channel_title};
use serde_json::Value;

use crate::support::{Device, cloud, make_device, sign_in};

const ROLES: [VaultChannelRole; 3] = [VaultChannelRole::Files, VaultChannelRole::Sync, VaultChannelRole::Inbox];

async fn vault(directory: &Path, vault_id: &str) -> (Device, VaultLayout) {
    let device = make_device(directory, None, "device", |_| {});
    sign_in(&device).await;
    let layout = device.transport.create_vault(vault_id, None).await.unwrap();
    (device, layout)
}

fn text(value: &str) -> PostMessageOptions {
    PostMessageOptions {
        text: Some(value.to_owned()),
        ..PostMessageOptions::default()
    }
}

fn document(upload: DocumentUpload, caption: Option<&str>) -> PostMessageOptions {
    PostMessageOptions {
        text: caption.map(str::to_owned),
        document: Some(upload),
        ..PostMessageOptions::default()
    }
}

#[tokio::test]
async fn create_vault_builds_channels_folder_and_is_idempotent() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let cloud = cloud(directory.path(), None);

    assert_eq!(device.transport.create_vault("vlt_demo", None).await.unwrap(), layout);
    assert_eq!(device.transport.find_vaults().await.unwrap(), vec![layout.clone()]);
    for role in ROLES {
        let chat = cloud.chat(layout.channel_id(role), None).unwrap();
        assert_eq!(chat.title, channel_title(role));
        assert_eq!(chat.about, channel_about(role, "vlt_demo"));
        assert!(chat.creator && chat.muted);
        assert_eq!(chat.archived, role != VaultChannelRole::Inbox);
        assert!(chat.id.to_string().starts_with("-100"));
    }
    let folder: BTreeSet<i64> = cloud.folders(None).unwrap()[CHAT_FOLDER_TITLE]
        .iter()
        .copied()
        .collect();
    assert_eq!(
        folder,
        BTreeSet::from([layout.files_channel_id, layout.sync_channel_id, layout.inbox_channel_id])
    );
    assert_eq!(
        device
            .transport
            .create_vault("not a vault id", None)
            .await
            .unwrap_err()
            .code,
        "validation_failed"
    );
}

#[tokio::test]
async fn create_vault_completes_a_partially_created_vault() {
    let directory = tempfile::tempdir().unwrap();
    let device = make_device(directory.path(), None, "device", |_| {});
    sign_in(&device).await;
    let files = cloud(directory.path(), None)
        .create_channel(
            channel_title(VaultChannelRole::Files),
            &channel_about(VaultChannelRole::Files, "vlt_half"),
            true,
            None,
        )
        .unwrap();

    let layout = device.transport.create_vault("vlt_half", None).await.unwrap();

    assert_eq!(layout.files_channel_id, files.id);
    assert_eq!(device.transport.find_vaults().await.unwrap(), vec![layout]);
}

#[tokio::test]
async fn find_vaults_follows_discovery_rules() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let cloud = cloud(directory.path(), None);
    for role in ROLES {
        cloud
            .create_channel(
                &format!("Bento · {}", role.as_str()),
                &channel_about(role, "vlt_foreign"),
                false,
                None,
            )
            .unwrap();
    }
    cloud
        .create_channel(
            "Bento · Archivos",
            &channel_about(VaultChannelRole::Files, "vlt_incomplete"),
            true,
            None,
        )
        .unwrap();
    cloud
        .create_channel(
            "Noticias",
            &channel_about(VaultChannelRole::Sync, "vlt_retitled"),
            true,
            None,
        )
        .unwrap();
    let second = device.transport.create_vault("vlt_second", None).await.unwrap();

    assert_eq!(device.transport.find_vaults().await.unwrap(), vec![layout, second]);
}

#[tokio::test]
async fn header_is_posted_pinned_and_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let transport = &device.transport;
    assert_eq!(transport.read_header_text(&layout).await.unwrap(), None);

    let first = transport
        .publish_header_text(&layout, r#"{"bento":"vault-header","v":1,"n":1}"#)
        .await
        .unwrap();
    let second = transport
        .publish_header_text(&layout, r#"{"bento":"vault-header","v":1,"n":2}"#)
        .await
        .unwrap();

    assert!(second > first);
    assert_eq!(
        transport.read_header_text(&layout).await.unwrap().as_deref(),
        Some(r#"{"bento":"vault-header","v":1,"n":2}"#)
    );
    assert!(
        cloud(directory.path(), None)
            .message(layout.sync_channel_id, first, None)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        transport
            .publish_header_text(&layout, &"x".repeat(4097))
            .await
            .unwrap_err()
            .code,
        "validation_failed"
    );
    transport.delete_sync_messages(&layout, &[second]).await.unwrap();
    assert_eq!(transport.read_header_text(&layout).await.unwrap(), None);
}

#[tokio::test]
async fn sync_documents_and_text_are_listed_in_order_with_kinds() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let transport = &device.transport;
    let batch = transport
        .post_sync_document(&layout, SyncMessageKind::Batch, b"sealed-batch")
        .await
        .unwrap();
    let header = transport
        .publish_header_text(&layout, r#"{"bento":"vault-header","v":1}"#)
        .await
        .unwrap();
    let pairing = transport
        .post_sync_text(
            &layout,
            SyncMessageKind::Pairing,
            r#"{"bento":"pair_request","id":"r1"}"#,
        )
        .await
        .unwrap();
    cloud(directory.path(), None)
        .post_message(layout.sync_channel_id, &text("hola desde el móvil"), None)
        .unwrap();
    let snapshot = transport
        .post_sync_document(&layout, SyncMessageKind::Snapshot, &[b's'; 300])
        .await
        .unwrap();

    let listed = transport.list_sync_messages(&layout, 0, 100).await.unwrap();

    let described: Vec<(i64, SyncMessageKind)> = listed.iter().map(|item| (item.message_id, item.kind)).collect();
    assert_eq!(
        described,
        vec![
            (batch.message_id, SyncMessageKind::Batch),
            (header, SyncMessageKind::Header),
            (pairing.message_id, SyncMessageKind::Pairing),
            (snapshot.message_id, SyncMessageKind::Snapshot),
        ]
    );
    assert_eq!(listed[0], batch);
    assert!(batch.filename.ends_with(".bsync") && batch.size_bytes == 12);
    assert_eq!(listed[2].text.as_deref(), Some(r#"{"bento":"pair_request","id":"r1"}"#));
    assert_eq!(listed[2].filename, "");
    assert!(snapshot.filename.ends_with(".bsnap"));
    assert_eq!(
        transport.list_sync_messages(&layout, header, 1).await.unwrap(),
        vec![listed[2].clone()]
    );
    assert_eq!(
        transport
            .download_sync_document(&layout, batch.message_id, None)
            .await
            .unwrap(),
        b"sealed-batch"
    );
    assert_eq!(
        transport
            .download_sync_document(&layout, batch.message_id, Some(12))
            .await
            .unwrap(),
        b"sealed-batch"
    );
    assert_eq!(
        transport
            .download_sync_document(&layout, batch.message_id, Some(11))
            .await
            .unwrap_err()
            .code,
        "validation_failed"
    );
    assert_eq!(
        transport
            .post_sync_document(&layout, SyncMessageKind::Header, b"{}")
            .await
            .unwrap_err()
            .code,
        "validation_failed"
    );

    transport
        .delete_sync_messages(&layout, &[batch.message_id, 999])
        .await
        .unwrap();

    let remaining: Vec<i64> = transport
        .list_sync_messages(&layout, 0, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.message_id)
        .collect();
    assert_eq!(remaining, vec![header, pairing.message_id, snapshot.message_id]);
    for gone in [batch.message_id, pairing.message_id] {
        assert_eq!(
            transport
                .download_sync_document(&layout, gone, None)
                .await
                .unwrap_err()
                .code,
            "sync_message_missing"
        );
    }
}

#[tokio::test]
async fn edited_sync_messages_are_flagged_refused_and_never_read_as_the_header() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let transport = &device.transport;
    let cloud = cloud(directory.path(), None);
    let batch = transport
        .post_sync_document(&layout, SyncMessageKind::Batch, b"sealed-batch")
        .await
        .unwrap();
    let header = transport
        .publish_header_text(&layout, r#"{"bento":"vault-header","v":1}"#)
        .await
        .unwrap();
    assert!(
        !transport
            .list_sync_messages(&layout, 0, 100)
            .await
            .unwrap()
            .iter()
            .any(|item| item.edited)
    );

    let replacement = DocumentUpload::from_bytes(b"other bytes".to_vec(), "x.bsync")
        .with_mime_type("application/octet-stream")
        .with_kind(TelegramMediaKind::Document);
    let edited = cloud
        .edit_message(layout.sync_channel_id, batch.message_id, None, Some(&replacement), None)
        .unwrap();
    cloud
        .edit_message(
            layout.sync_channel_id,
            header,
            Some(r#"{"bento":"vault-header","v":1}"#),
            None,
            None,
        )
        .unwrap();

    assert!(edited.edit_date.is_some());
    assert_eq!(edited.media.as_ref().unwrap().size_bytes, 11);
    let listed = transport.list_sync_messages(&layout, 0, 100).await.unwrap();
    let flagged = |id: i64| listed.iter().find(|item| item.message_id == id).unwrap().edited;
    assert!(flagged(batch.message_id) && flagged(header));
    let refused = transport
        .download_sync_document(&layout, batch.message_id, None)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "integrity_failed");
    assert_eq!(refused.details.get("what"), Some(&Value::from(SYNC_MESSAGE_EDITED)));
    assert_eq!(refused.details.len(), 1);
    assert_eq!(transport.read_header_text(&layout).await.unwrap(), None);
    assert_eq!(
        cloud
            .edit_message(layout.sync_channel_id, 999, Some("{}"), None, None)
            .unwrap_err()
            .code,
        "storage_unavailable"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_for_activity_detects_new_sync_and_inbox_messages() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let transport = &device.transport;
    let root = directory.path().to_path_buf();
    transport.list_sync_messages(&layout, 0, 100).await.unwrap();
    transport.list_inbox(&layout, 0, 50).await.unwrap();

    let started = Instant::now();
    assert!(!transport.wait_for_activity(&layout, 0.3).await.unwrap());
    assert!(started.elapsed() >= Duration::from_millis(300));

    for channel_id in [layout.sync_channel_id, layout.inbox_channel_id] {
        let root = root.clone();
        let post_later = async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            tokio::task::spawn_blocking(move || {
                let upload = DocumentUpload::from_bytes(b"x".to_vec(), "photo.jpg").with_mime_type("image/jpeg");
                cloud(&root, None)
                    .post_message(channel_id, &document(upload, None), None)
                    .unwrap();
            })
            .await
            .unwrap();
            Instant::now()
        };
        let (woke, posted_at) = tokio::join!(transport.wait_for_activity(&layout, 5.0), post_later);
        assert!(woke.unwrap());
        assert!(posted_at.elapsed() < Duration::from_secs(1));
    }

    // Arrivals between a listing and the wait are not missed, and are reported once.
    transport.list_sync_messages(&layout, 0, 100).await.unwrap();
    cloud(&root, None)
        .post_message(layout.sync_channel_id, &text(r#"{"bento":"pair_offer"}"#), None)
        .unwrap();
    assert!(transport.wait_for_activity(&layout, 5.0).await.unwrap());
    assert!(!transport.wait_for_activity(&layout, 0.2).await.unwrap());
}

#[tokio::test]
async fn inbox_items_download_react_and_delete() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let transport = &device.transport;
    let cloud = cloud(directory.path(), None);
    cloud
        .post_message(layout.inbox_channel_id, &text("solo texto"), None)
        .unwrap();
    let photo = cloud
        .post_message(
            layout.inbox_channel_id,
            &document(
                DocumentUpload::from_bytes(b"jpeg-bytes".to_vec(), "foto.jpg"),
                Some("mira"),
            ),
            None,
        )
        .unwrap();
    let report = cloud
        .post_message(
            layout.inbox_channel_id,
            &document(DocumentUpload::from_bytes(b"%PDF".to_vec(), "informe.pdf"), None),
            None,
        )
        .unwrap();

    let items = transport.list_inbox(&layout, 0, 50).await.unwrap();

    let described: Vec<(i64, TelegramMediaKind, &str, &str, Option<i64>)> = items
        .iter()
        .map(|item| {
            (
                item.message_id,
                item.kind,
                item.filename.as_str(),
                item.mime_type.as_str(),
                item.size_bytes,
            )
        })
        .collect();
    assert_eq!(
        described,
        vec![
            (photo.id, TelegramMediaKind::Photo, "foto.jpg", "image/jpeg", Some(10)),
            (
                report.id,
                TelegramMediaKind::Document,
                "informe.pdf",
                "application/pdf",
                Some(4)
            ),
        ]
    );
    assert_eq!(
        transport.list_inbox(&layout, photo.id, 50).await.unwrap(),
        vec![items[1].clone()]
    );
    assert_eq!(
        transport.list_inbox(&layout, 0, 1).await.unwrap(),
        vec![items[0].clone()]
    );
    let target = transport
        .download_inbox_item(&layout, photo.id, &directory.path().join("out").join("foto.jpg"))
        .await
        .unwrap();
    assert_eq!(std::fs::read(target).unwrap(), b"jpeg-bytes");

    transport.react_inbox_item(&layout, photo.id, "⚠️").await.unwrap();
    transport.react_inbox_item(&layout, photo.id, "✅").await.unwrap();
    assert_eq!(
        cloud
            .message(layout.inbox_channel_id, photo.id, None)
            .unwrap()
            .unwrap()
            .reactions,
        vec!["✅".to_owned()]
    );
    assert_eq!(
        transport.react_inbox_item(&layout, 999, "✅").await.unwrap_err().code,
        "storage_unavailable"
    );

    transport.delete_inbox_items(&layout, &[photo.id]).await.unwrap();
    let remaining: Vec<i64> = transport
        .list_inbox(&layout, 0, 50)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.message_id)
        .collect();
    assert_eq!(remaining, vec![report.id]);
}

#[tokio::test]
async fn remote_parts_upload_download_range_and_delete() {
    let directory = tempfile::tempdir().unwrap();
    let (device, layout) = vault(directory.path(), "vlt_demo").await;
    let parts = &device.parts;
    let source = directory.path().join("part.bin");
    let content: Vec<u8> = (0..4).flat_map(|_| 0..=255_u8).collect();
    std::fs::write(&source, &content).unwrap();

    let first = parts.upload_part(&layout, &source, "a1b2.bpart").await.unwrap();
    let second = parts.upload_part(&layout, &source, "c3d4.bpart").await.unwrap();

    assert_eq!(
        first,
        RemotePart {
            channel_id: layout.files_channel_id,
            message_id: first.message_id,
            size_bytes: 1024,
        }
    );
    assert_eq!(second.message_id, first.message_id + 1);
    let downloaded = parts
        .download_part(&first, &directory.path().join("down").join("part.bin"))
        .await
        .unwrap();
    assert_eq!(std::fs::read(downloaded).unwrap(), content);
    assert_eq!(
        parts.read_part_range(&first, 250, 10).await.unwrap(),
        vec![250, 251, 252, 253, 254, 255, 0, 1, 2, 3]
    );
    assert_eq!(
        parts.read_part_range(&first, 1020, 100).await.unwrap(),
        vec![252, 253, 254, 255]
    );
    assert_eq!(
        parts.read_part_range(&first, -1, 1).await.unwrap_err().code,
        "validation_failed"
    );
    let message = cloud(directory.path(), None)
        .message(layout.files_channel_id, first.message_id, None)
        .unwrap()
        .unwrap();
    let media = message.media.unwrap();
    assert_eq!(
        (media.filename.as_str(), media.mime_type.as_str()),
        ("a1b2.bpart", "application/octet-stream")
    );

    parts
        .delete_parts(&[
            first,
            second,
            RemotePart {
                channel_id: layout.files_channel_id,
                message_id: 999,
                size_bytes: 1,
            },
        ])
        .await
        .unwrap();

    assert_eq!(
        parts
            .download_part(&first, &directory.path().join("gone.bin"))
            .await
            .unwrap_err()
            .code,
        "storage_unavailable"
    );
    let docs = directory
        .path()
        .join("chats")
        .join(layout.files_channel_id.to_string())
        .join("docs");
    assert_eq!(std::fs::read_dir(docs).unwrap().count(), 0);
}

#[tokio::test]
async fn vault_calls_require_a_signed_in_instance() {
    let directory = tempfile::tempdir().unwrap();
    let (_, layout) = vault(directory.path(), "vlt_demo").await;
    let stranger = make_device(directory.path(), None, "device", |_| {});
    let part = RemotePart {
        channel_id: layout.files_channel_id,
        message_id: 1,
        size_bytes: 1,
    };

    let codes = [
        stranger.transport.find_vaults().await.unwrap_err().code,
        stranger.transport.read_header_text(&layout).await.unwrap_err().code,
        stranger.parts.read_part_range(&part, 0, 1).await.unwrap_err().code,
        stranger.chats.list_chats(None, 100).await.unwrap_err().code,
    ];
    assert!(codes.iter().all(|code| code == "telegram_not_authorized"), "{codes:?}");
    let missing = VaultLayout {
        vault_id: "vlt_x".to_owned(),
        files_channel_id: -1,
        sync_channel_id: -2,
        inbox_channel_id: -3,
    };
    let (device, _) = vault(&directory.path().join("other"), "vlt_demo").await;
    assert_eq!(
        device
            .transport
            .list_sync_messages(&missing, 0, 100)
            .await
            .unwrap_err()
            .code,
        "storage_unavailable"
    );
}
