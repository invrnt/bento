//! Critical journeys 20-29 (`docs/testing/critical-journeys.md`) across real processes.
//!
//! One simulated Telegram account (fake cloud directory) and the
//! relay double are shared by devices A, B and C, each running the real `bento-sidecar` with its own data
//! directory. The journeys build on each other in order (first run -> pairing -> convergence -> backup -> inbox ->
//! removal -> recovery), so they run as one test.
//!
//! Multi-process and slow (about a minute): ignored by default.
//! Run: `cargo test -p bento-cli --test e2e_journeys -- --ignored`.

mod e2e_support;

use std::collections::BTreeSet;

use bento_adapters::fake_telegram::PostMessageOptions;
use bento_adapters::fake_telegram::model::DocumentUpload;
use bento_domain::vault::VaultChannelRole;
use e2e_support::relay::RelayDouble;
use e2e_support::*;
use reqwest::Method;
use serde_json::{Value, json};

/// Ids and secrets carried from one journey to the next.
#[derive(Default)]
struct Story {
    vault_id: String,
    recovery_code: String,
    document_id: String,
    photo_id: String,
    device_b_id: String,
    folder_id: String,
    album_id: String,
    backup_asset_id: String,
    after_removal_id: String,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "e2e: multi-process journeys; run with --ignored"]
async fn telegram_first_journeys() {
    let relay = RelayDouble::start().await;
    let root = tempfile::tempdir().unwrap();
    let world = World::new(root.path(), &relay.url);
    let mut story = Story::default();

    let a = journey_20_first_run_qr_vault_upload_and_streaming(&world, &mut story).await;
    let mut b = journey_21_second_device_joins_by_code_over_the_relay(&world, &a, &mut story).await;
    journey_23_concurrent_edits_delete_restore_and_purge_converge(&world, &a, &b, &mut story).await;
    journey_26_folder_backup_reaches_the_other_device_and_pause_stops_it(&world, &a, &b, &mut story).await;
    journey_27_inbox_document_is_imported_and_acknowledged(&world, &a, &b).await;
    journey_28_share_to_a_chat_and_import_from_saved_messages(&world, &a, &b, &story).await;
    journey_25_removing_a_device_rotates_keys_and_forces_a_new_kit(&world, &a, &mut b, &mut story).await;
    let c = journey_24_fresh_device_restores_the_library_with_the_recovery_code(&world, &a, &story).await;
    journey_29_flood_wait_and_offline_show_a_calm_status_and_resume(&world, &a, &c, &story).await;
    journey_26b_new_backup_source_is_watched_without_a_worker_restart(&world, &a).await;
}

async fn journey_20_first_run_qr_vault_upload_and_streaming(world: &World, story: &mut Story) -> Device {
    let a = world.device("a", DeviceOptions::default()).await;
    assert_eq!(a.get("/account").await["step"], "signed_out");
    assert_eq!(a.get("/vault").await["state"], "signed_out");

    let account = a.sign_in_with_qr().await;
    assert_eq!(account["account"]["display_name"], "Ana Demo");
    assert_eq!(a.get("/vault").await["state"], "no_vault");

    let created = a.post("/vault", Value::Null).await;
    assert_eq!(created["vault"]["state"], "ready");
    assert_eq!(created["vault"]["devices_count"], 1);
    let recovery_code = s(&created["recovery_code"]);
    assert!(recovery_code.split('-').count() >= 6);
    assert!(!created["recovery_qr"]["rows"].as_array().unwrap().is_empty());
    story.vault_id = s(&created["vault"]["vault_id"]);
    story.recovery_code = recovery_code.clone();
    assert!(attention_kinds(&a).await.contains("recovery_kit"));
    let wrong_group = if recovery_code.ends_with("ZZZZ") {
        "YYYY"
    } else {
        "ZZZZ"
    };
    let mismatch = a
        .request(
            Method::POST,
            "/vault/recovery-code/confirm",
            Some(json!({"last_group": wrong_group})),
            &[400],
        )
        .await;
    assert_eq!(mismatch.json()["error"]["code"], "recovery_group_mismatch");
    let last_group = recovery_code.rsplit('-').next().unwrap();
    let saved = a
        .post("/vault/recovery-code/confirm", json!({"last_group": last_group}))
        .await;
    assert_eq!(saved["recovery_kit_saved"], true);
    assert!(!attention_kinds(&a).await.contains("recovery_kit"));

    let channels = world.vault_channels();
    assert_eq!(channels.keys().cloned().collect::<Vec<_>>(), ["files", "inbox", "sync"]);
    assert!(channels.values().all(|chat| chat.muted));
    let folder: BTreeSet<i64> = world.cloud().folders(None).unwrap()["Bento"].iter().copied().collect();
    assert_eq!(folder, channels.values().map(|chat| chat.id).collect::<BTreeSet<_>>());

    let (document_bytes, photo_bytes) = (document_bytes(), photo_bytes());
    let document = a
        .upload("factura-e2e.txt", &document_bytes, "text/plain", "drive")
        .await;
    let photo = a.upload("playa-e2e.jpg", &photo_bytes, "image/jpeg", "photos").await;
    story.document_id = s(&document["id"]);
    story.photo_id = s(&photo["id"]);

    wait_for_remote_upload(&a, &story.document_id, 40.0).await;
    wait_for_remote_upload(&a, &story.photo_id, 40.0).await;
    let parts = world.files_channel_parts();
    assert!(parts.len() >= 2);
    for part in parts.values() {
        assert!(!contains(part, &document_bytes[..64]) && !contains(part, &photo_bytes[16..80]));
    }

    assert_eq!(a.download(&story.document_id).await, document_bytes);
    assert_ranged_content(&a, &story.document_id, &document_bytes, 100, 1099).await;
    assert_ranged_content(&a, &story.photo_id, &photo_bytes, 0, 31).await;
    a
}

async fn journey_21_second_device_joins_by_code_over_the_relay(world: &World, a: &Device, story: &mut Story) -> Device {
    // Manual login: B's own QR is never auto-approved, so only the host's approval can sign it in.
    let mut b = world
        .device(
            "b",
            DeviceOptions {
                manual_login: true,
                ..DeviceOptions::default()
            },
        )
        .await;
    assert_eq!(b.get("/account").await["step"], "signed_out");
    assert_eq!(b.get("/vault").await["state"], "signed_out");

    pair_over_relay(a, &b).await;

    assert_eq!(b.get("/account").await["step"], "authorized");
    let status = wait_for_vault_ready(&b, 40.0).await;
    assert_eq!(status["vault_id"], story.vault_id.as_str());
    let wanted: BTreeSet<String> = [story.document_id.clone(), story.photo_id.clone()].into();
    wait_until(
        async || {
            let mut seen = b.drive_assets().await;
            seen.extend(b.timeline_ids().await);
            wanted.is_subset(&seen).then_some(())
        },
        40.0,
        0.2,
        || "A's library on B".into(),
    )
    .await;
    assert_eq!(b.download(&story.document_id).await, document_bytes());
    assert_ranged_content(&b, &story.document_id, &document_bytes(), 2000, 2999).await;

    let devices = items(&a.get("/devices").await);
    assert_eq!(devices.iter().filter(|item| item["removed_at"].is_null()).count(), 2);
    story.device_b_id = s(&devices.iter().find(|item| item["current"] == false).unwrap()["id"]);

    b.restart().await; // the Telegram session and the keyring survive a restart
    assert_eq!(b.get("/account").await["step"], "authorized");
    assert_eq!(
        wait_for_vault_ready(&b, 40.0).await["vault_id"],
        story.vault_id.as_str()
    );
    assert_eq!(b.download(&story.photo_id).await, photo_bytes());
    b
}

async fn journey_23_concurrent_edits_delete_restore_and_purge_converge(
    world: &World,
    a: &Device,
    b: &Device,
    story: &mut Story,
) {
    let folder = a.post("/drive/folders", json!({"name": "Facturas"})).await;
    let folder_id = s(&folder["id"]);
    wait_until(
        async || b.drive_folders().await.contains(&folder_id).then_some(()),
        30.0,
        0.2,
        || "A's folder on B".into(),
    )
    .await;

    // Interleaved edits on both devices without waiting for sync in between.
    let (document, photo) = (story.document_id.clone(), story.photo_id.clone());
    a.post(
        &format!("/drive/items/{document}/move"),
        json!({"folder_id": folder_id}),
    )
    .await;
    b.patch(
        &format!("/drive/items/{document}"),
        json!({"name": "factura-renombrada.txt"}),
    )
    .await;
    b.post(&format!("/photos/{photo}/favorite"), json!({"favorite": true}))
        .await;
    let album = a.post("/photos/albums", json!({"title": "Vacaciones"})).await;
    let album_id = s(&album["id"]);
    a.post(&format!("/photos/albums/{album_id}/items"), json!({"asset_id": photo}))
        .await;
    a.patch(&format!("/drive/folders/{folder_id}"), json!({"name": "Facturas 2026"}))
        .await;
    b.patch(
        &format!("/drive/folders/{folder_id}"),
        json!({"name": "Facturas Hogar"}),
    )
    .await;
    story.folder_id = folder_id.clone();
    story.album_id = album_id.clone();

    let snapshot = wait_for_convergence(a, b, |_| true, 40.0).await;
    assert!(["Facturas 2026", "Facturas Hogar"].contains(&snapshot.folders[&folder_id].as_str()));
    assert_eq!(
        snapshot.assets[&document],
        ("factura-renombrada.txt".to_string(), Some(folder_id.clone()), false)
    );
    assert!(snapshot.assets[&photo].2);
    assert_eq!(
        snapshot.albums[&album_id],
        ("Vacaciones".to_string(), vec![photo.clone()])
    );
    assert_eq!(
        b.get(&format!("/photos/albums/{album_id}")).await["asset_ids"],
        json!([photo])
    );
    b.delete(&format!("/photos/albums/{album_id}/items/{photo}")).await;
    wait_for_convergence(
        a,
        b,
        |shot| shot.albums.get(&album_id) == Some(&("Vacaciones".to_string(), vec![])),
        40.0,
    )
    .await;

    a.delete(&format!("/assets/{document}")).await;
    let snapshot = wait_for_convergence(a, b, |shot| shot.trash.contains_key(&document), 40.0).await;
    assert!(!snapshot.assets.contains_key(&document));

    assert_eq!(
        b.post("/trash/restore", json!({"ids": [document]})).await["restored"],
        1
    );
    let snapshot = wait_for_convergence(a, b, |shot| shot.assets.contains_key(&document), 40.0).await;
    assert_eq!(snapshot.assets[&document].1.as_deref(), Some(folder_id.as_str()));
    assert!(snapshot.trash.is_empty());

    let before: BTreeSet<i64> = world.files_channel_parts().into_keys().collect();
    let doomed = b
        .upload("borrar-e2e.txt", &unique_bytes("borrar"), "text/plain", "drive")
        .await;
    let doomed_id = s(&doomed["id"]);
    wait_for_remote_upload(b, &doomed_id, 40.0).await;
    let doomed_parts: BTreeSet<i64> = world
        .files_channel_parts()
        .into_keys()
        .filter(|id| !before.contains(id))
        .collect();
    assert!(!doomed_parts.is_empty());
    wait_until(
        async || a.drive_assets().await.contains(&doomed_id).then_some(()),
        30.0,
        0.2,
        || "B's upload on A".into(),
    )
    .await;
    b.delete(&format!("/assets/{doomed_id}")).await;
    wait_for_convergence(a, b, |shot| shot.trash.contains_key(&doomed_id), 40.0).await;
    let purged = a.post("/trash/purge", json!({"ids": [doomed_id]})).await;
    assert_eq!(purged["purged"], 1, "{purged}");
    wait_until(
        async || {
            let now: BTreeSet<i64> = world.files_channel_parts().into_keys().collect();
            doomed_parts.is_disjoint(&now).then_some(())
        },
        30.0,
        0.2,
        || "purged parts deleted from the Files channel".into(),
    )
    .await;
    let snapshot = wait_for_convergence(a, b, |shot| !shot.trash.contains_key(&doomed_id), 40.0).await;
    assert!(!snapshot.assets.contains_key(&doomed_id));
    assert!(a.asset(&doomed_id).await.is_none() && b.asset(&doomed_id).await.is_none());
}

async fn journey_26_folder_backup_reaches_the_other_device_and_pause_stops_it(
    world: &World,
    a: &Device,
    b: &Device,
    story: &mut Story,
) {
    let source_dir = world.root.join("a-pictures");
    std::fs::create_dir(&source_dir).unwrap();
    write_settled(&source_dir.join("existente.txt"), &unique_bytes("existente"));

    let source = a
        .post(
            "/backup/sources",
            json!({"path": source_dir.display().to_string(), "label": "Fotos de A"}),
        )
        .await;
    assert!(source["enabled"] == true && source["label"] == "Fotos de A", "{source}");
    let existing = wait_for_named_asset(a, "existente.txt", 30.0).await;
    wait_for_remote_upload(a, &existing, 40.0).await;

    write_settled(&source_dir.join("nueva.txt"), &unique_bytes("nueva"));
    let added = wait_for_named_asset(a, "nueva.txt", 30.0).await;
    wait_for_named_asset(b, "nueva.txt", 30.0).await;
    assert_eq!(b.download(&added).await, unique_bytes("nueva"));

    let policy = a.patch("/backup/policy", json!({"paused": true})).await;
    assert!(
        policy["paused"] == true && policy["effective_paused"] == true,
        "{policy}"
    );
    write_settled(&source_dir.join("en-pausa.txt"), &unique_bytes("en-pausa"));
    a.post(&format!("/backup/sources/{}/scan", s(&source["id"])), Value::Null)
        .await;
    assert_absent_for(a, "en-pausa.txt", 5.0).await;

    std::fs::remove_file(source_dir.join("existente.txt")).unwrap();
    a.patch("/backup/policy", json!({"paused": false})).await;
    let on_battery = a.post("/backup/power", json!({"on_battery": true})).await;
    assert!(
        on_battery["pause_on_battery"] == true
            && on_battery["on_battery"] == true
            && on_battery["effective_paused"] == true,
        "{on_battery}"
    );
    assert_eq!(
        a.post("/backup/power", json!({"on_battery": false})).await["effective_paused"],
        false
    );
    wait_for_named_asset(a, "en-pausa.txt", 30.0).await;
    assert!(
        library_snapshot(a).await.assets.contains_key(&existing),
        "source deletions never delete from Bento"
    );
    story.backup_asset_id = added;
}

async fn journey_27_inbox_document_is_imported_and_acknowledged(world: &World, a: &Device, b: &Device) {
    let inbox = world.channel_id(VaultChannelRole::Inbox);
    let content = unique_bytes("recibo-bandeja");
    let mut upload = DocumentUpload::from_bytes(content.clone(), "recibo-bandeja.txt");
    upload.mime_type = Some("text/plain".into());
    let message = world
        .cloud()
        .post_message(
            inbox,
            &PostMessageOptions {
                document: Some(upload),
                ..PostMessageOptions::default()
            },
            None,
        )
        .unwrap();

    let imported = wait_for_named_asset(a, "recibo-bandeja.txt", 40.0).await;
    wait_until(
        async || {
            let current = world.cloud().message(inbox, message.id, None).unwrap();
            current
                .is_some_and(|item| item.reactions.iter().any(|reaction| reaction == "✅"))
                .then_some(())
        },
        20.0,
        0.2,
        || "✅ reaction on the Inbox message".into(),
    )
    .await;
    wait_for_named_asset(b, "recibo-bandeja.txt", 30.0).await;
    assert_eq!(a.download(&imported).await, content);
    let names = library_names(a).await;
    assert_eq!(names.iter().filter(|name| *name == "recibo-bandeja.txt").count(), 1);
}

async fn journey_28_share_to_a_chat_and_import_from_saved_messages(
    world: &World,
    a: &Device,
    b: &Device,
    story: &Story,
) {
    let chats = items(&a.get("/telegram/chats").await);
    assert_eq!(chats[0]["kind"], "saved");
    assert!(!chats.iter().any(|chat| s(&chat["title"]).starts_with("Bento")));
    let carlos = chats.iter().find(|chat| chat["title"] == "Carlos Ruiz").unwrap();
    let carlos_id = carlos["id"].as_i64().unwrap();
    let cloud = world.cloud();
    let before = cloud.last_message_id(carlos_id, None).unwrap();
    assert_eq!(
        a.post(
            &format!("/assets/{}/share/telegram", story.backup_asset_id),
            json!({"chat_id": carlos["id"]})
        )
        .await,
        json!({"sent": true, "reused": false})
    );
    let shared = cloud.last_message_id(carlos_id, None).unwrap();
    assert!(shared > before);
    let path = cloud.document_path(carlos_id, shared, None).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), unique_bytes("nueva"));

    let saved = id_text(&chats[0]["id"]);
    let media = items(
        &a.get_query("/telegram/import/media", &[("chat_id", &saved), ("kind", "all")])
            .await,
    );
    assert!(!media.is_empty());
    let names: BTreeSet<String> = media.iter().map(|item| s(&item["filename"])).collect();
    for _ in 0..2 {
        // importing twice adds nothing the second time
        let queued = a
            .post("/telegram/import", json!({"chat_id": chats[0]["id"], "all": true}))
            .await;
        assert!(!queued["job_id"].is_null(), "{queued}");
        wait_until(
            async || {
                let have: BTreeSet<String> = library_names(a).await.into_iter().collect();
                names.is_subset(&have).then_some(())
            },
            30.0,
            0.2,
            || "Saved Messages media on A".into(),
        )
        .await;
    }
    wait_until(
        async || {
            a.jobs()
                .await
                .iter()
                .filter(|job| job["type"] == "telegram_import")
                .all(|job| job["status"] == "succeeded")
                .then_some(())
        },
        30.0,
        0.2,
        || "imports finished".into(),
    )
    .await;
    let mut imported: Vec<String> = library_names(a)
        .await
        .into_iter()
        .filter(|name| names.contains(name))
        .collect();
    imported.sort();
    assert_eq!(imported, names.iter().cloned().collect::<Vec<_>>(), "{imported:?}");
    wait_until(
        async || {
            let have: BTreeSet<String> = library_names(b).await.into_iter().collect();
            names.is_subset(&have).then_some(())
        },
        30.0,
        0.2,
        || "imported media on B".into(),
    )
    .await;
}

async fn journey_25_removing_a_device_rotates_keys_and_forces_a_new_kit(
    world: &World,
    a: &Device,
    b: &mut Device,
    story: &mut Story,
) {
    let epoch_before = world.vault_header()["current_epoch"].as_i64().unwrap();

    let removal = a.delete(&format!("/devices/{}", story.device_b_id)).await;
    assert_eq!(removal["device"]["id"], story.device_b_id.as_str());
    assert!(!removal["device"]["removed_at"].is_null());
    assert_eq!(removal["telegram_session_closed"], true);
    let new_code = s(&removal["recovery_code"]);
    assert!(!new_code.is_empty() && new_code != story.recovery_code);
    assert_eq!(
        a.post(
            "/vault/recovery-code/verify",
            json!({"recovery_code": story.recovery_code})
        )
        .await,
        json!({"valid": false})
    );
    assert_eq!(
        a.post("/vault/recovery-code/verify", json!({"recovery_code": new_code}))
            .await,
        json!({"valid": true})
    );
    story.recovery_code = new_code;
    let ids: BTreeSet<String> = items(&a.get("/devices").await)
        .iter()
        .map(|item| s(&item["id"]))
        .collect();
    assert!(!ids.contains(&story.device_b_id));
    wait_until(
        async || (world.vault_header()["current_epoch"].as_i64().unwrap() > epoch_before).then_some(()),
        20.0,
        0.2,
        || "key rotation".into(),
    )
    .await;

    wait_until(
        async || (b.get("/account").await["step"] == "signed_out").then_some(()),
        30.0,
        0.2,
        || "B signed out".into(),
    )
    .await;
    let secret = a
        .upload(
            "despues-de-quitar-b.txt",
            &unique_bytes("despues"),
            "text/plain",
            "drive",
        )
        .await;
    let secret_id = s(&secret["id"]);
    wait_for_remote_upload(a, &secret_id, 40.0).await;
    assert_absent_for(b, "despues-de-quitar-b.txt", 5.0).await;
    let state = s(&b.get("/sync/status").await["state"]);
    assert!(
        ["paused", "error", "offline", "disabled"].contains(&state.as_str()),
        "{state}"
    );
    story.after_removal_id = secret_id.clone();

    // Signing in to Telegram again does not give the removed device the new keys: the rotation that left it out
    // locks it (keys dropped, local library kept) until it joins again under a new identity.
    // B was started with manual login; its own QR needs the dev approval endpoint.
    b.sign_in_with_qr().await;
    wait_until(
        async || {
            let status = b.get("/sync/status").await;
            (status["state"] == "paused" && status["error"]["code"] == "device_removed").then_some(())
        },
        30.0,
        0.2,
        || "B learns it was removed".into(),
    )
    .await;
    let vault = b.get("/vault").await;
    assert!(
        vault["state"] == "locked" && vault["reason"] == "device_removed",
        "{vault}"
    );
    assert!(attention_kinds(b).await.contains("device_removed"));
    assert!(named_asset(b, "despues-de-quitar-b.txt").await.is_none());
    assert!(b.asset(&secret_id).await.is_none());
}

async fn journey_24_fresh_device_restores_the_library_with_the_recovery_code(
    world: &World,
    a: &Device,
    story: &Story,
) -> Device {
    let c = world.device("c", DeviceOptions::default()).await;
    c.sign_in_with_qr().await;
    assert_eq!(c.get("/vault").await["state"], "locked");
    let bogus = "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG-HHHH-JJJJ";
    let wrong = c
        .request(
            Method::POST,
            "/vault/unlock",
            Some(json!({"recovery_code": bogus})),
            &[400],
        )
        .await;
    assert_eq!(wrong.json()["error"]["code"], "recovery_code_invalid");
    assert!(!wrong.text().contains("AAAA"));

    let unlocked = c
        .post("/vault/unlock", json!({"recovery_code": story.recovery_code}))
        .await;
    assert!(
        ["ready", "bootstrapping"].contains(&s(&unlocked["state"]).as_str()),
        "{unlocked}"
    );
    assert_eq!(unlocked["vault_id"], story.vault_id.as_str());
    wait_for_vault_ready(&c, 40.0).await;
    let snapshot = wait_for_convergence(a, &c, |shot| shot.assets.contains_key(&story.after_removal_id), 60.0).await;
    assert!(snapshot.assets.contains_key(&story.document_id) && snapshot.albums.contains_key(&story.album_id));
    assert_eq!(c.download(&story.document_id).await, document_bytes());
    let devices = items(&a.get("/devices").await);
    // A and C; B stays removed
    assert_eq!(devices.len(), 2);
    assert_eq!(devices.iter().filter(|item| item["current"] == false).count(), 1);
    c
}

async fn journey_29_flood_wait_and_offline_show_a_calm_status_and_resume(
    world: &World,
    a: &Device,
    c: &Device,
    story: &Story,
) {
    let fake = world.cloud();
    fake.inject_fault("flood_wait", 6.0).unwrap();
    let queued = a
        .upload("durante-espera.txt", &unique_bytes("espera"), "text/plain", "drive")
        .await;
    let queued_id = s(&queued["id"]);
    a.patch(
        &format!("/drive/items/{}", story.photo_id),
        json!({"name": "playa-en-espera.jpg"}),
    )
    .await;
    a.sync_now().await;
    let waiting = wait_until(
        async || a.sync_state("waiting").await,
        15.0,
        0.2,
        || "A sync waiting".into(),
    )
    .await;
    assert!(!waiting["waiting_until"].is_null(), "{waiting}");
    assert_eq!(waiting["error"]["code"], "telegram_flood_wait");
    let activity = a.get("/activity").await;
    assert_ne!(activity["summary"], "offline");
    assert!(
        !activity["attention"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "sync_error" || item["kind"] == "upload_failed"),
        "{activity}"
    );
    assert!(
        asset_jobs(a, &queued_id, "remote_upload")
            .await
            .iter()
            .all(|job| job["status"] != "failed")
    );

    wait_for_remote_upload(a, &queued_id, 40.0).await;
    let photo = story.photo_id.clone();
    wait_for_convergence(
        a,
        c,
        |shot| {
            shot.assets.contains_key(&queued_id)
                && shot
                    .assets
                    .get(&photo)
                    .is_some_and(|row| row.0 == "playa-en-espera.jpg")
        },
        40.0,
    )
    .await;

    fake.inject_fault("network", 5.0).unwrap();
    a.patch(
        &format!("/drive/items/{}", story.document_id),
        json!({"name": "factura-sin-red.txt"}),
    )
    .await;
    a.sync_now().await;
    wait_until(
        async || a.sync_state("offline").await,
        15.0,
        0.2,
        || "A sync offline".into(),
    )
    .await;
    assert_eq!(a.get("/activity").await["summary"], "offline");
    let document = story.document_id.clone();
    wait_for_convergence(
        a,
        c,
        |shot| {
            shot.assets
                .get(&document)
                .is_some_and(|row| row.0 == "factura-sin-red.txt")
        },
        40.0,
    )
    .await;
    wait_until(
        async || a.sync_state("idle").await,
        15.0,
        0.2,
        || "A sync idle again".into(),
    )
    .await;
}

async fn journey_26b_new_backup_source_is_watched_without_a_worker_restart(world: &World, a: &Device) {
    let source_dir = world.root.join("a-documents");
    std::fs::create_dir(&source_dir).unwrap();
    let source = a
        .post(
            "/backup/sources",
            json!({"path": source_dir.display().to_string(), "label": "Documentos de A"}),
        )
        .await;
    let source_id = source["id"].clone();
    wait_until(
        async || {
            items(&a.get("/backup/sources").await)
                .iter()
                .any(|item| item["id"] == source_id && !item["last_scan_at"].is_null())
                .then_some(())
        },
        15.0,
        0.2,
        || "the initial scan of the (empty) folder".into(),
    )
    .await;
    write_settled(&source_dir.join("recien-llegado.txt"), &unique_bytes("recien-llegado"));
    wait_for_named_asset(a, "recien-llegado.txt", 8.0).await;
}
