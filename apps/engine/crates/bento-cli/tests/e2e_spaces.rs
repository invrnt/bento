//! Journeys S1-S9 and S12 of shared spaces (`docs/design/shared-spaces.md`) across real processes: several people, each with
//! their own Telegram account and devices, over one fake cloud. Everything a person does goes through HTTP.
//!
//! Four stories, because each step needs what the ones before it left. They run by default (CI runs no ignored test),
//! on Linux only: the other platforms' jobs are about their native libraries.
#![cfg(target_os = "linux")]

mod e2e_support;

use bento_domain::sync::SyncOpKind;
use e2e_support::relay::RelayDouble;
use e2e_support::spaces::*;
use e2e_support::*;
use reqwest::Method;
use serde_json::{Value, json};

/// S1, S2, S6, S5, S3 and S7: Ana's family space seen from Carlos's side.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn carlos_in_the_family_space() {
    let relay = RelayDouble::start().await;
    let root = tempfile::tempdir().unwrap();
    let world = World::new(root.path(), &relay.url);
    let ((ana, _), (laptop, _)) = tokio::join!(
        first_device(&world, "ana", "laptop"),
        first_device(&world, "carlos", "laptop")
    );

    let family = s1_carlos_joins_and_what_he_adds_is_his(&ana, &laptop).await;
    let phone = s2_the_space_appears_on_a_second_device(&world, &laptop, &family).await;
    s6_only_ana_deletes_what_ana_added(&world, &ana, &laptop, &family).await;
    let recovery_code = s5_a_lost_phone_reads_nothing_new(&world, &ana, &laptop, phone, &family).await;
    let tablet = s3_everything_comes_back_with_the_recovery_kit(&world, laptop, &recovery_code, &family).await;
    s7_leaving_keeps_the_uploads_and_changes_the_keys(&ana, &tablet, &family).await;
    assert_not_logged(&[&ana, &tablet], &[family.link]);
}

/// S4 and S8, with a third member.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_family_space_loses_a_member_and_ends() {
    let root = tempfile::tempdir().unwrap();
    let world = World::new(root.path(), "");
    let ((ana, _), (carlos, _), (beto, _)) = tokio::join!(
        first_device(&world, "ana", "laptop"),
        first_device(&world, "carlos", "laptop"),
        first_device(&world, "beto", "laptop")
    );
    let space = create_space(&ana, "Familia").await;
    let (_, first) = admit(&ana, &carlos, &space, CARLOS).await;
    let (_, second) = admit(&ana, &beto, &space, BETO).await;

    s4_a_removed_member_is_out_and_the_others_go_on(&world, &ana, &carlos, &beto, &space).await;
    s8_deleting_the_space_leaves_nothing(&ana, &beto, &space).await;
    assert_not_logged(&[&ana, &carlos, &beto], &[first, second]);
}

/// The library inside a space, organized by two people.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_family_organizes_its_library_together() {
    let root = tempfile::tempdir().unwrap();
    let world = World::new(root.path(), "");
    let ((ana, _), (carlos, _)) = tokio::join!(
        first_device(&world, "ana", "laptop"),
        first_device(&world, "carlos", "laptop")
    );
    let space = create_space(&ana, "Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;

    // Ana makes a folder and an album with a photo; Carlos puts a file of his in her folder.
    let folder = ana
        .post("/drive/folders", json!({"name": "Recibos", "space_id": space}))
        .await;
    let folder = s(&folder["id"]);
    let photo = upload_to_space(&ana, &space, "playa.jpg", &photo_bytes(), "image/jpeg").await;
    let album = ana
        .post("/photos/albums", json!({"title": "Viaje", "space_id": space}))
        .await;
    let album = s(&album["id"]);
    ana.post(&format!("/photos/albums/{album}/items"), json!({"asset_id": photo}))
        .await;
    settle_until(
        &[],
        async || {
            let albums = items(&carlos.get(&format!("/photos/albums?space={space}")).await);
            let shared = albums.first().is_some_and(|found| found["asset_ids"] == json!([photo]));
            (shared && drive_ids(&carlos, &space, None).await.contains(&folder)).then_some(())
        },
        "Ana's folder and album on Carlos's device",
    )
    .await;
    let receipt = upload_to_space(&carlos, &space, "recibo.txt", &unique_bytes("recibo"), "text/plain").await;
    carlos
        .post(&format!("/drive/items/{receipt}/move"), json!({"folder_id": folder}))
        .await;
    settle_until(
        &[],
        async || {
            drive_ids(&ana, &space, Some(&folder))
                .await
                .contains(&receipt)
                .then_some(())
        },
        "Carlos's file in Ana's folder",
    )
    .await;

    // Ana finds it, in the space only.
    let hit = settle_until(
        &[],
        async || {
            let found = ana.get(&format!("/search?q=recibo&space={space}")).await;
            items(&found)
                .into_iter()
                .find(|hit| hit["asset_id"] == receipt.as_str())
        },
        "Carlos's file in Ana's search",
    )
    .await;
    assert_eq!(hit["space_id"], space.as_str());
    assert!(items(&ana.get("/search?q=recibo").await).is_empty());
    for device in [&ana, &carlos] {
        assert!(drive_ids(device, "personal", None).await.is_empty(), "{}", device.name);
        assert!(device.timeline_ids().await.is_empty(), "{}", device.name);
        assert_eq!(device.get("/vault").await["usage"]["files"], 0, "{}", device.name);
    }

    // Carlos trashes Ana's photo; she sees who did it and restores it.
    carlos.delete(&format!("/assets/{photo}")).await;
    for device in [&ana, &carlos] {
        let entry = settle_until(
            &[],
            async || {
                let trash = items(&device.get(&format!("/trash?space={space}")).await);
                trash
                    .into_iter()
                    .find(|item| item["id"] == photo.as_str() && item["deleted_by"].is_object())
            },
            &format!("the photo in the trash of {}", device.name),
        )
        .await;
        assert_eq!(entry["added_by"], json!({"user_id": ANA, "name": "Ana Demo"}));
        assert_eq!(entry["deleted_by"], json!({"user_id": CARLOS, "name": "Carlos Ruiz"}));
        assert!(!in_trash(device, "personal", &photo).await);
    }
    let restored = ana.post("/trash/restore", json!({"ids": [photo]})).await;
    assert_eq!(restored["restored"], 1);
    settle_until(
        &[],
        async || is_live(&carlos, &photo).then_some(()),
        "the restored photo on Carlos's device",
    )
    .await;
    assert!(!in_trash(&carlos, &space, &photo).await);
    assert_eq!(carlos.download(&photo).await, photo_bytes());
}

/// S9 and S12: files go from one space to the other, and a folder of Carlos feeds the family's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_move_between_a_library_and_the_family_space() {
    let root = tempfile::tempdir().unwrap();
    let world = World::new(root.path(), "");
    let ((ana, _), (carlos, _)) = tokio::join!(
        first_device(&world, "ana", "laptop"),
        first_device(&world, "carlos", "laptop")
    );
    let space = create_space(&ana, "Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;

    s9_what_carlos_moves_changes_library_and_comes_back(&ana, &carlos, &space).await;
    s9_carlos_takes_a_photo_of_ana_with_him(&ana, &carlos, &space).await;
    s12_a_folder_for_the_family_reaches_nothing_else(&world, &ana, &carlos, &space).await;
}

/// Starts a transfer of one file, waits for its end and returns it with the id of the copy.
async fn transfer(device: &Device, asset_id: &str, target: &str, mode: &str) -> (Value, String) {
    let body = json!({"asset_ids": [asset_id], "target_space_id": target, "mode": mode});
    let started = device
        .request(Method::POST, "/spaces/transfer", Some(body), &[202])
        .await
        .json();
    assert_eq!(started["accepted"], 1);
    let id = s(&started["transfer_id"]);
    let ended = settle_until(
        &[],
        async || {
            let transfer = device.get(&format!("/spaces/transfers/{id}")).await;
            (transfer["state"] != "running").then_some(transfer)
        },
        &format!("the {mode} to {target}"),
    )
    .await;
    assert_eq!(
        (&ended["state"], &ended["done"]),
        (&json!("completed"), &json!(1)),
        "{ended}"
    );
    let sql = format!("SELECT copy_asset_id FROM space_transfer_items WHERE transfer_id = '{id}'");
    (ended, query(device, &sql).remove(0))
}

async fn undo(device: &Device, transfer: &Value) {
    let undone = device
        .post(&format!("/spaces/transfers/{}/undo", s(&transfer["id"])), Value::Null)
        .await;
    assert_eq!(undone["state"], "cancelled", "{undone}");
    assert!(!undone["undone_at"].is_null());
}

async fn wait_for_trash(device: &Device, space: &str, asset_id: &str) {
    settle_until(
        &[],
        async || in_trash(device, space, asset_id).await.then_some(()),
        &format!("{asset_id} in the trash of {}", device.name),
    )
    .await;
}

async fn s9_what_carlos_moves_changes_library_and_comes_back(ana: &Device, carlos: &Device, space: &str) {
    let photo = photo_bytes();
    let own = add_to_space(carlos, "personal", "playa.jpg", &photo, "image/jpeg").await;
    let (moved, copy) = transfer(carlos, &own, space, "move").await;
    assert_ne!(copy, own);
    assert!(
        in_trash(carlos, "personal", &own).await,
        "a move leaves the original in its trash"
    );
    assert_eq!(telegram_originals(carlos, &copy), [format!("{space} {}", photo.len())]);

    let seen = wait_for_asset(ana, &copy).await;
    assert_eq!(
        (&seen["space_id"], &seen["filename"]),
        (&json!(space), &json!("playa.jpg"))
    );
    assert_eq!(added_by(ana, space, &copy).await, "Carlos Ruiz");
    assert_eq!(ana.download(&copy).await, photo);
    assert!(ana.asset(&own).await.is_none());

    // It is news for Ana, once, and not for Carlos.
    let events = format!("/spaces/{space}/events");
    let news = items(&ana.get(&events).await);
    assert_eq!(news.len(), 1, "{news:?}");
    assert_eq!(
        (&news[0]["user"]["user_id"], &news[0]["count"]),
        (&json!(CARLOS), &json!(1))
    );
    assert_eq!(
        (&news[0]["sample_asset_ids"], &news[0]["notify"]),
        (&json!([copy]), &json!(true))
    );
    let shown = json!({"mark": "notified", "items": [
        {"id": news[0]["id"], "count": news[0]["count"], "last_at": news[0]["last_at"]}
    ]});
    let told = ana.post(&format!("{events}/ack"), shown).await;
    assert_eq!(items(&told)[0]["notify"], false);
    assert!(items(&carlos.get(&events).await).is_empty());

    undo(carlos, &moved).await;
    assert!(is_live(carlos, &own));
    assert_eq!(carlos.download(&own).await, photo);
    wait_for_trash(ana, space, &copy).await;
}

async fn s9_carlos_takes_a_photo_of_ana_with_him(ana: &Device, carlos: &Device, space: &str) {
    let content = unique_bytes("receta");
    let hers = upload_to_space(ana, space, "receta.txt", &content, "text/plain").await;
    wait_for_asset(carlos, &hers).await;

    // A copy: the family keeps its own, and nobody else sees the new one.
    let (copied, copy) = transfer(carlos, &hers, "personal", "copy").await;
    assert!(is_live(carlos, &hers));
    assert_eq!(carlos.asset(&copy).await.unwrap()["space_id"], "personal");
    assert_eq!(carlos.download(&copy).await, content);
    // Trashed before its upload, it would wait for the next backfill when the move below brings it back.
    wait_for_remote_upload(carlos, &copy, 60.0).await;
    undo(carlos, &copied).await;
    assert!(in_trash(carlos, "personal", &copy).await && is_live(carlos, &hers));

    // A move: Ana sees who took it, and gets it back.
    let (moved, copy) = transfer(carlos, &hers, "personal", "move").await;
    wait_for_trash(ana, space, &hers).await;
    let trash = items(&ana.get(&format!("/trash?space={space}")).await);
    let entry = trash.iter().find(|item| item["id"] == hers.as_str()).unwrap();
    assert_eq!(entry["deleted_by"]["user_id"], CARLOS);
    assert!(ana.asset(&copy).await.is_none(), "his own copy is only his");
    undo(carlos, &moved).await;
    settle_until(
        &[],
        async || is_live(ana, &hers).then_some(()),
        "Ana's file back in the space",
    )
    .await;
    assert!(is_live(carlos, &hers) && !is_live(carlos, &copy));
}

async fn s12_a_folder_for_the_family_reaches_nothing_else(world: &World, ana: &Device, carlos: &Device, space: &str) {
    let folder = world.root.join("carlos-camara");
    std::fs::create_dir(&folder).unwrap();
    write_settled(&folder.join("vieja.txt"), &unique_bytes("vieja"));
    let personal = || query(carlos, "SELECT id FROM assets WHERE space_id = 'personal' ORDER BY id");
    let before = personal();

    let source = carlos
        .post(
            "/backup/sources",
            json!({"path": folder.display().to_string(), "label": "Cámara", "space_id": space}),
        )
        .await;
    assert_eq!(source["space_id"], space);
    // Written now: what was there before the family got the folder stays out.
    std::fs::write(folder.join("nueva.txt"), unique_bytes("nueva")).unwrap();
    let arrived = settle_until(
        &[],
        async || {
            let sql = "SELECT id FROM assets WHERE original_filename = 'nueva.txt'";
            query(ana, sql).into_iter().next()
        },
        "the new file on Ana's device",
    )
    .await;
    assert_eq!(ana.download(&arrived).await, unique_bytes("nueva"));
    assert_eq!(carlos.asset(&arrived).await.unwrap()["space_id"], space);
    assert_eq!(personal(), before, "nothing reached his own library");
    assert!(query(carlos, "SELECT id FROM assets WHERE original_filename = 'vieja.txt'").is_empty());
    let sources = items(&carlos.get("/backup/sources").await);
    assert_eq!(
        (&sources[0]["files_done"], &sources[0]["error"]),
        (&json!(1), &Value::Null),
        "{sources:?}"
    );
}

/// What `/drive/items` lists in a space, at its root or in a folder.
async fn drive_ids(device: &Device, space: &str, folder_id: Option<&str>) -> Vec<String> {
    let folder = folder_id.map(|id| format!("&folder_id={id}")).unwrap_or_default();
    let listing = device
        .get(&format!("/drive/items?limit=200&space={space}{folder}"))
        .await;
    items(&listing).iter().map(|item| s(&item["id"])).collect()
}

struct FamilySpace {
    id: String,
    link: String,
    anas_photo: String,
    carlos_photo: String,
    /// The same bytes in Carlos's personal library.
    own_photo: String,
}

fn is_live(device: &Device, asset_id: &str) -> bool {
    let sql = format!("SELECT id FROM assets WHERE id = '{asset_id}' AND deleted_at IS NULL");
    query(device, &sql) == [asset_id]
}

async fn in_trash(device: &Device, space: &str, asset_id: &str) -> bool {
    items(&device.get(&format!("/trash?space={space}")).await)
        .iter()
        .any(|item| item["id"] == asset_id)
}

async fn device_id(device: &Device, current: bool) -> String {
    let devices = items(&device.get("/devices").await);
    let found = devices
        .iter()
        .find(|item| item["current"] == current && item["removed_at"].is_null());
    s(&found.expect("the device is listed")["id"])
}

async fn s1_carlos_joins_and_what_he_adds_is_his(ana: &Device, carlos: &Device) -> FamilySpace {
    let id = create_space(ana, "Familia").await;
    let anas_photo = upload_to_space(ana, &id, "ana.txt", &unique_bytes("ana"), "text/plain").await;
    let (join, link) = admit(ana, carlos, &id, CARLOS).await;
    assert_eq!(join["space_id"], id.as_str());
    assert_eq!(join["owner"]["name"], "Ana Demo");
    for device in [ana, carlos] {
        assert_eq!(member_ids(device, &id).await, [ANA, CARLOS], "{}", device.name);
    }
    let joined = attention(carlos, "space_joined").await;
    assert_eq!(joined.len(), 1, "{joined:?}");
    assert_eq!(joined[0]["params"]["name"], "Familia");
    assert!(attention(ana, "space_join_request").await.is_empty());

    // Both screens show the same emojis.
    let of_carlos = member(ana, &id, CARLOS).await["safety_emojis"].clone();
    assert!(of_carlos.as_array().is_some_and(|emojis| !emojis.is_empty()));
    assert_eq!(of_carlos, member(carlos, &id, ANA).await["safety_emojis"]);

    // Carlos keeps the photo in his own library too: two items with the same bytes, one per space.
    let photo = photo_bytes();
    let own_photo = add_to_space(carlos, "personal", "carlos.jpg", &photo, "image/jpeg").await;
    let carlos_photo = add_to_space(carlos, &id, "carlos.jpg", &photo, "image/jpeg").await;
    assert_ne!(own_photo, carlos_photo);
    for (asset_id, space_id) in [(&own_photo, "personal"), (&carlos_photo, id.as_str())] {
        wait_for_remote_upload(carlos, asset_id, 60.0).await;
        assert_eq!(
            telegram_originals(carlos, asset_id),
            [format!("{space_id} {}", photo.len())]
        );
        assert_eq!(carlos.download(asset_id).await, photo);
    }
    let seen = wait_for_asset(ana, &carlos_photo).await;
    assert_eq!(seen["space_id"], id.as_str());
    assert_eq!(added_by(ana, &id, &carlos_photo).await, "Carlos Ruiz");
    assert_eq!(ana.download(&carlos_photo).await, photo);
    assert!(ana.asset(&own_photo).await.is_none(), "his own copy is only his");
    // What was there before he came is his too.
    wait_for_asset(carlos, &anas_photo).await;
    assert_eq!(added_by(carlos, &id, &anas_photo).await, "Ana Demo");
    assert_eq!(carlos.download(&anas_photo).await, unique_bytes("ana"));
    FamilySpace {
        id,
        link,
        anas_photo,
        carlos_photo,
        own_photo,
    }
}

async fn s2_the_space_appears_on_a_second_device(world: &World, laptop: &Device, family: &FamilySpace) -> Device {
    let mut phone = new_spaces_device(world, "carlos", "phone");
    phone.options.manual_login = true;
    phone.start(true).await;
    pair_over_relay(laptop, &phone).await;
    wait_for_vault_ready(&phone, 40.0).await;

    let space = wait_for_active_space(&phone, &family.id).await;
    assert_eq!((&space["name"], &space["role"]), (&json!("Familia"), &json!("member")));
    for asset_id in [&family.anas_photo, &family.carlos_photo] {
        wait_for_asset(&phone, asset_id).await;
    }
    assert_eq!(phone.download(&family.anas_photo).await, unique_bytes("ana"));
    // Pairing is not joining: nobody is told that this person joined.
    assert!(attention(&phone, "space_joined").await.is_empty());
    phone
}

async fn s6_only_ana_deletes_what_ana_added(world: &World, ana: &Device, carlos: &Device, family: &FamilySpace) {
    let (space, photo) = (&family.id, &family.anas_photo);
    let spare = upload_to_space(carlos, space, "sobra.txt", &unique_bytes("sobra"), "text/plain").await;
    wait_for_asset(ana, &spare).await;

    carlos.delete(&format!("/assets/{photo}")).await;
    carlos.delete(&format!("/assets/{spare}")).await;
    settle_until(
        &[],
        async || (in_trash(ana, space, photo).await && in_trash(ana, space, &spare).await).then_some(()),
        "what Carlos deleted in Ana's trash",
    )
    .await;
    let refused = carlos
        .request(Method::POST, "/trash/purge", Some(json!({"ids": [photo]})), &[403])
        .await;
    assert_eq!(refused.json()["error"]["code"], "space_purge_not_allowed");
    let bulk = carlos.post("/trash/purge", json!({"ids": [photo, spare]})).await;
    assert_eq!(bulk["kept"], 1, "{bulk}");
    assert!(bulk["purged"] == 1 || bulk["deferred"] == json!([spare]), "{bulk}");
    settle_until(
        &[],
        async || ana.asset(&spare).await.is_none().then_some(()),
        "Carlos's own file gone from Ana's device",
    )
    .await;
    assert!(in_trash(carlos, space, photo).await && in_trash(ana, space, photo).await);

    let restored = ana.post("/trash/restore", json!({"ids": [photo]})).await;
    assert_eq!(restored["restored"], 1);
    settle_until(
        &[],
        async || is_live(carlos, photo).then_some(()),
        "Ana's file back on Carlos's device",
    )
    .await;

    // A client that skips the check: Carlos's real keys, his own account, and an op nobody may accept from him.
    let refused_ops = |device: &Device| -> i64 {
        state_value(device, space, "skipped_ops").map_or(0, |count| count.parse().unwrap())
    };
    let before = refused_ops(ana);
    let keys = space_keys(carlos, space).await;
    let telegram = bare_telegram(world, CARLOS).await;
    let purge = operation(&device_id(carlos, true).await, SyncOpKind::Purge, photo, json!({}));
    post_batch(&telegram, &space_layout(carlos, space), CARLOS, &keys, purge).await;
    settle_until(
        &[],
        async || (refused_ops(ana) > before).then_some(()),
        "Ana's device refusing the forged purge",
    )
    .await;
    assert!(is_live(ana, photo));
    assert_eq!(ana.download(photo).await, unique_bytes("ana"));
}

/// Returns the recovery code Carlos has after removing the phone.
async fn s5_a_lost_phone_reads_nothing_new(
    world: &World,
    ana: &Device,
    laptop: &Device,
    mut phone: Device,
    family: &FamilySpace,
) -> String {
    let space = &family.id;
    let stolen = space_keys(&phone, space).await;
    phone.stop();
    let phone_id = device_id(laptop, false).await;
    let removal = laptop.delete(&format!("/devices/{phone_id}")).await;
    let recovery_code = s(&removal["recovery_code"]);

    let version = format!(
        "SELECT CAST(key_version AS TEXT) FROM space_members \
         WHERE space_id = '{space}' AND user_id = {CARLOS}"
    );
    let old_version = stolen.member.key_version;
    settle_until(
        &[laptop, ana],
        async || {
            let known = [ana, laptop].map(|device| query(device, &version)[0].parse::<i64>().unwrap());
            known.iter().all(|version| *version > old_version).then_some(())
        },
        "Carlos's new keys",
    )
    .await;
    for device in [ana, laptop] {
        assert_eq!(member_ids(device, space).await, [ANA, CARLOS], "{}", device.name);
    }
    wait_for_active_space(laptop, space).await;
    let current = settle_until(
        &[laptop, ana],
        async || {
            let keys = space_keys(laptop, space).await;
            (keys.keyring.current_epoch > stolen.keyring.current_epoch).then_some(keys)
        },
        "the space's new key",
    )
    .await;

    // The laptop goes on, in both directions, and the phone's keys open none of it.
    let telegram = bare_telegram(world, CARLOS).await;
    let layout = space_layout(laptop, space);
    let before = last_sync_message(&telegram, &layout).await;
    let new = upload_to_space(ana, space, "nuevo.txt", &unique_bytes("nuevo"), "text/plain").await;
    wait_for_asset(laptop, &new).await;
    assert_eq!(laptop.download(&new).await, unique_bytes("nuevo"));
    let reply = upload_to_space(laptop, space, "respuesta.txt", &unique_bytes("respuesta"), "text/plain").await;
    wait_for_asset(ana, &reply).await;
    let (readable, posted) = readable_batches(&telegram, &layout, &current.keyring, before).await;
    assert!(posted >= 2 && readable == posted, "{readable} of {posted}");
    let (readable, _) = readable_batches(&telegram, &layout, &stolen.keyring, before).await;
    assert_eq!(readable, 0, "the lost phone's keys open new data");

    let forged = operation(
        &phone_id,
        SyncOpKind::Upsert,
        "asset_forged_phone",
        asset_fields("falsa.jpg"),
    );
    let message_id = post_batch(&telegram, &layout, CARLOS, &stolen, forged).await;
    for device in [ana, laptop] {
        assert_eq!(wait_for_skipped(device, space, message_id).await, "below_epoch_floor");
        assert!(device.asset("asset_forged_phone").await.is_none(), "{}", device.name);
    }
    recovery_code
}

async fn s3_everything_comes_back_with_the_recovery_kit(
    world: &World,
    mut laptop: Device,
    recovery_code: &str,
    family: &FamilySpace,
) -> Device {
    laptop.stop();
    std::fs::remove_dir_all(laptop.data_dir()).unwrap();
    drop(laptop);

    let tablet = spaces_device(world, "carlos", "tablet").await;
    tablet.sign_in_with_qr().await;
    assert_eq!(tablet.get("/vault").await["state"], "locked");
    tablet
        .post("/vault/unlock", json!({"recovery_code": recovery_code}))
        .await;
    wait_for_vault_ready(&tablet, 60.0).await;
    let space = wait_for_active_space(&tablet, &family.id).await;
    assert_eq!(space["name"], "Familia");
    for asset_id in [&family.anas_photo, &family.carlos_photo] {
        wait_for_asset(&tablet, asset_id).await;
    }
    assert_eq!(tablet.download(&family.carlos_photo).await, photo_bytes());
    assert_eq!(added_by(&tablet, &family.id, &family.carlos_photo).await, "Carlos Ruiz");
    wait_for_asset(&tablet, &family.own_photo).await;
    tablet
}

async fn s7_leaving_keeps_the_uploads_and_changes_the_keys(ana: &Device, carlos: &Device, family: &FamilySpace) {
    let space = &family.id;
    let refused = ana
        .request(Method::POST, &format!("/spaces/{space}/leave"), None, &[409])
        .await;
    assert_eq!(refused.json()["error"]["code"], "space_owner_cannot_leave");
    let before = space_keys(ana, space).await.keyring.current_epoch;

    // Nothing of his is still on its way, so nobody has to be asked.
    settle_until(
        &[],
        async || {
            let answer = carlos
                .request(Method::POST, &format!("/spaces/{space}/leave"), None, &[200, 409])
                .await;
            if answer.status.as_u16() == 200 {
                assert_eq!(answer.json(), json!({"left": true}));
                return Some(());
            }
            assert_eq!(answer.json()["error"]["code"], "space_uploads_pending");
            None
        },
        "Carlos leaving",
    )
    .await;
    assert_eq!(wait_for_end(carlos, space).await, "left");
    assert!(carlos.asset(&family.anas_photo).await.is_none());
    assert!(carlos.asset(&family.carlos_photo).await.is_none());
    assert_eq!(carlos.download(&family.own_photo).await, photo_bytes());
    for kind in ["space_removed", "space_closed"] {
        assert!(attention(carlos, kind).await.is_empty(), "they did it themselves");
    }
    let dismissed = carlos.post(&format!("/spaces/{space}/dismiss"), Value::Null).await;
    assert_eq!(dismissed, json!({"dismissed": true}));
    assert!(listed(carlos, space).await.is_none());

    settle_until(
        &[ana],
        async || {
            let epoch = space_keys(ana, space).await.keyring.current_epoch;
            let settled = listed(ana, space).await.unwrap()["pending_removals"] == json!([]);
            (epoch > before && settled && member_ids(ana, space).await == [ANA]).then_some(())
        },
        "new keys without Carlos",
    )
    .await;
    assert!(!member(ana, space, CARLOS).await["left_at"].is_null());
    assert_eq!(added_by(ana, space, &family.carlos_photo).await, "Carlos Ruiz");
    assert_eq!(ana.download(&family.carlos_photo).await, photo_bytes());
}

async fn s4_a_removed_member_is_out_and_the_others_go_on(
    world: &World,
    ana: &Device,
    carlos: &Device,
    beto: &Device,
    space: &str,
) {
    // Carlos was there when Beto came.
    let news = settle_until(
        &[carlos],
        async || {
            let news = attention(carlos, "space_member_joined").await;
            (!news.is_empty()).then_some(news)
        },
        "the news of Beto",
    )
    .await;
    assert_eq!((news.len(), &news[0]["params"]["user_id"]), (1, &json!(BETO)));
    let photo = upload_to_space(ana, space, "familia.txt", &unique_bytes("familia"), "text/plain").await;
    for device in [carlos, beto] {
        wait_for_asset(device, &photo).await;
    }
    let old_keys = space_keys(carlos, space).await;
    let carlos_device = device_id(carlos, true).await;
    let not_owner = beto
        .request(
            Method::DELETE,
            &format!("/spaces/{space}/members/{CARLOS}"),
            None,
            &[403],
        )
        .await;
    assert_eq!(not_owner.json()["error"]["code"], "space_owner_required");

    let removal = ana.delete(&format!("/spaces/{space}/members/{CARLOS}")).await;
    assert_eq!(removal["telegram_removed"], true);
    settle_until(
        &[ana, beto],
        async || {
            let settled = listed(ana, space).await.unwrap()["pending_removals"] == json!([]);
            let known = [member_ids(ana, space).await, member_ids(beto, space).await];
            (settled && known.iter().all(|ids| ids == &[ANA, BETO])).then_some(())
        },
        "Carlos out of the space",
    )
    .await;

    // Carlos cannot post any more. Whatever still arrives with his old keys counts for nobody.
    let telegram = bare_telegram(world, BETO).await;
    let layout = space_layout(beto, space);
    let forged = operation(
        &carlos_device,
        SyncOpKind::Upsert,
        "asset_forged",
        asset_fields("falsa.jpg"),
    );
    let message_id = post_batch(&telegram, &layout, CARLOS, &old_keys, forged).await;
    for device in [ana, beto] {
        assert_eq!(wait_for_skipped(device, space, message_id).await, "below_epoch_floor");
        assert!(device.asset("asset_forged").await.is_none(), "{}", device.name);
    }
    let after = upload_to_space(beto, space, "despues.txt", &unique_bytes("despues"), "text/plain").await;
    wait_for_asset(ana, &after).await;
    assert_eq!(added_by(ana, space, &after).await, "Beto Gómez");
    assert_eq!(ana.download(&after).await, unique_bytes("despues"));

    assert_eq!(wait_for_end(carlos, space).await, "removed");
    for asset_id in [&photo, &after] {
        assert!(carlos.asset(asset_id).await.is_none());
    }
    assert_notice_until_dismissed(carlos, space, "space_removed").await;
}

async fn s8_deleting_the_space_leaves_nothing(ana: &Device, beto: &Device, space: &str) {
    let path = format!("/spaces/{space}");
    let wrong = json!({"confirm_name": "Otra"});
    let mismatch = ana.request(Method::DELETE, &path, Some(wrong), &[400]).await;
    assert_eq!(mismatch.json()["error"]["code"], "space_confirm_mismatch");
    let name = json!({"confirm_name": "Familia"});
    let not_owner = beto.request(Method::DELETE, &path, Some(name.clone()), &[403]).await;
    assert_eq!(not_owner.json()["error"]["code"], "space_owner_required");
    let deleted = ana.request(Method::DELETE, &path, Some(name), &[200]).await;
    assert_eq!(deleted.json(), json!({"deleted": true}));

    assert_eq!(wait_for_end(ana, space).await, "closed");
    // Beto's device either read that the space was deleted before its channels went, or found them gone.
    let state = wait_for_end(beto, space).await;
    assert!(["closed", "removed"].contains(&state.as_str()), "{state}");
    for device in [ana, beto] {
        assert_eq!(
            query(device, "SELECT id FROM assets"),
            Vec::<String>::new(),
            "{}",
            device.name
        );
    }
    assert_notice_until_dismissed(beto, space, &format!("space_{state}")).await;
    assert!(attention(ana, "space_closed").await.is_empty(), "she did it herself");
}

/// `kind` is told once, with the name of the organizer, and goes when it is dismissed.
async fn assert_notice_until_dismissed(device: &Device, space: &str, kind: &str) {
    let notices = attention(device, kind).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    let params = &notices[0]["params"];
    assert_eq!(
        (&params["name"], &params["by"]),
        (&json!("Familia"), &json!("Ana Demo"))
    );
    device.post(&format!("/spaces/{space}/dismiss"), Value::Null).await;
    assert!(listed(device, space).await.is_none());
    assert!(attention(device, kind).await.is_empty());
}
