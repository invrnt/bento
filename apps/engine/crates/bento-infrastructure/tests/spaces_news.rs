//! Stage 36b: what others did in a shared space ("Novedades") and the notice about many items in the trash, on whole
//! devices that join, sync and restart (contract `api/shared-spaces-contract.md` § 8).

mod spaces_lifecycle_support;
mod spaces_support;
mod sync_support;

use bento_application::spaces::directory::SpaceChanges;
use bento_application::spaces::lifecycle::notices::SpaceNotice;
use bento_domain::activity::AttentionKind;
use bento_domain::assets::AssetKind;
use bento_domain::space_news::{SeenNews, SpaceEventKind, SpaceNews, SpaceNewsMark};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::repositories::ClockPort;
use serde_json::Value;
use spaces_lifecycle_support::*;
use spaces_support::{ANA, CARLOS};

const HOUR: f64 = 3600.0;

async fn news(device: &Device, space: &str) -> Vec<SpaceNews> {
    device.spaces().events(space, 50).await.unwrap()
}

fn sample_ids(entry: &SpaceNews) -> Vec<&str> {
    entry.samples.iter().map(|item| item.asset_id.as_str()).collect()
}

fn shown(entry: &SpaceNews) -> [SeenNews; 1] {
    [SeenNews {
        id: entry.id.clone(),
        count: entry.count,
        last_at: entry.last_at,
    }]
}

async fn set_notify(device: &Device, space: &str, notify: bool) {
    let changes = SpaceChanges {
        name: None,
        color: None,
        notify: Some(notify),
    };
    device.spaces().change(space, &changes).await.unwrap();
}

/// `(the world, Ana, Carlos, their space)`. The space had a photo of Ana before Carlos came.
async fn family(world: &World) -> (Device, Device, String) {
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    ana.add_asset(&space, "asset_before").await;
    settle(&[&ana]).await;
    world.clock.advance(HOUR);
    admit(&ana, &carlos, &space).await;
    settle(&[&ana, &carlos]).await;
    world.clock.advance(60.0);
    (ana, carlos, space)
}

#[tokio::test]
async fn others_are_news_once_and_what_was_there_before_is_not() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (mut ana, carlos, space) = family(&world).await;
    assert!(carlos.has_asset("asset_before"));
    assert!(news(&carlos, &space).await.is_empty(), "that is history");

    carlos.add_asset(&space, "asset_1").await;
    world.clock.advance(60.0);
    carlos.add_asset(&space, "asset_2").await;
    ana.add_asset(&space, "asset_ana").await;
    let last_at = world.clock.now();
    settle(&[&carlos, &ana]).await;

    let found = news(&ana, &space).await;
    assert_eq!(found.len(), 1, "not her own: {found:?}");
    let entry = &found[0];
    assert_eq!(
        (entry.user.user_id, entry.kind, entry.count),
        (CARLOS, SpaceEventKind::Added, 2)
    );
    assert_eq!(entry.media_count, 2);
    assert_eq!(sample_ids(entry), ["asset_2", "asset_1"]);
    assert_eq!(
        (entry.samples[0].kind, entry.samples[0].name.as_str()),
        (AssetKind::Image, "asset_2.jpg")
    );
    assert_eq!(entry.last_at, last_at);
    assert!(entry.user.name.is_some());
    assert!(entry.notify && !entry.seen);
    let mine = news(&carlos, &space).await;
    assert_eq!(sample_ids(&mine[0]), ["asset_ana"]);

    // Told, and the device restarts.
    let spaces = ana.spaces();
    spaces
        .mark_events(&space, SpaceNewsMark::Notified, &shown(entry))
        .await
        .unwrap();
    ana.restart();
    let told = news(&ana, &space).await;
    assert!(!told[0].notify && !told[0].seen);
    let spaces = ana.spaces();
    spaces
        .mark_events(&space, SpaceNewsMark::Seen, &shown(&told[0]))
        .await
        .unwrap();
    ana.restart();
    assert!(news(&ana, &space).await[0].seen);

    // More that day opens the strip again, without another notification.
    carlos.add_asset(&space, "asset_3").await;
    settle(&[&carlos, &ana]).await;
    let more = news(&ana, &space).await;
    assert_eq!(more[0].count, 3);
    assert!(!more[0].seen && !more[0].notify);

    // The next day is another entry, silent while the space is.
    world.clock.advance(24.0 * HOUR);
    set_notify(&ana, &space, false).await;
    carlos.add_asset(&space, "asset_4").await;
    carlos.set_trashed("asset_1", true);
    settle(&[&carlos, &ana]).await;
    let next = news(&ana, &space).await;
    let summary: Vec<(SpaceEventKind, i64)> = next.iter().map(|entry| (entry.kind, entry.count)).collect();
    assert_eq!(summary.len(), 3, "{next:?}");
    assert!(summary.contains(&(SpaceEventKind::Trashed, 1)) && summary.contains(&(SpaceEventKind::Added, 1)));
    assert!(next.iter().all(|entry| !entry.notify));
    set_notify(&ana, &space, true).await;
    let notified: Vec<String> = news(&ana, &space)
        .await
        .into_iter()
        .filter(|entry| entry.notify)
        .map(|entry| entry.samples[0].asset_id.clone())
        .collect();
    assert_eq!(notified, ["asset_4"], "what went to the trash is not announced");

    assert_eq!(
        ana.spaces().events("spc_nope", 50).await.unwrap_err().code,
        "space_not_found"
    );
    assert_eq!(
        ana.spaces().events(PERSONAL_SPACE_ID, 50).await.unwrap_err().code,
        "space_not_found"
    );
}

/// `count` items of the space that `user_id` sent to the trash now, as sync leaves them here.
fn trashed_by(device: &Device, space: &str, user_id: i64, prefix: &str, count: i64) {
    let now = bento_adapters::sync::mapping::to_db_datetime(&device.clock.now());
    let sql = format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {count}) \
         INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, processing_state, \
         created_at, updated_at, deleted_at, space_id, added_by_user_id, deleted_by_user_id) \
         SELECT '{prefix}_' || i, 'image', 'photos', 'x.jpg', 'x.jpg', 'image/jpeg', 1, '{prefix}_' || i, 'indexed', \
         '2026-01-01 00:00:00.000000', '{now}', '{now}', '{space}', {ANA}, {user_id} FROM n"
    );
    device
        .db
        .with_conn(|conn| {
            conn.execute_batch(&sql)?;
            Ok(())
        })
        .unwrap();
}

async fn bulk(device: &Device) -> Vec<SpaceNotice> {
    device.reconcile().await;
    let notices = device.spaces().notices().await.unwrap();
    notices
        .into_iter()
        .filter(|notice| notice.kind == AttentionKind::SpaceBulkTrash)
        .collect()
}

fn param(notice: &SpaceNotice, name: &str) -> Value {
    let found = notice.params.iter().find(|(key, _)| *key == name);
    found.map(|(_, value)| value.clone()).unwrap_or_default()
}

#[tokio::test]
async fn more_than_two_hundred_items_in_the_trash_are_told_once() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (mut ana, _carlos, space) = family(&world).await;

    trashed_by(&ana, &space, ANA, "own", 300);
    trashed_by(&ana, &space, CARLOS, "first", 200);
    assert!(
        bulk(&ana).await.is_empty(),
        "her own do not count, and 200 is not more than 200"
    );
    world.clock.advance(25.0 * HOUR);
    trashed_by(&ana, &space, CARLOS, "late", 1);
    assert!(bulk(&ana).await.is_empty(), "not within 24 hours");

    trashed_by(&ana, &space, CARLOS, "second", 200);
    // The switch of the space is about what is added.
    set_notify(&ana, &space, false).await;
    let told = bulk(&ana).await;
    assert_eq!(told.len(), 1);
    assert_eq!(param(&told[0], "user_id"), CARLOS);
    assert_eq!(param(&told[0], "count"), 201);
    assert_eq!(param(&told[0], "space_id"), space.as_str());

    world.clock.advance(HOUR);
    trashed_by(&ana, &space, CARLOS, "third", 50);
    ana.restart();
    let grown = bulk(&ana).await;
    assert_eq!((grown.len(), &grown[0].id), (1, &told[0].id), "the same notice");
    assert_eq!(param(&grown[0], "count"), 251);

    world.clock.advance(72.0 * HOUR);
    assert!(bulk(&ana).await.is_empty());
    ana.restart();
    assert!(bulk(&ana).await.is_empty(), "and not again");
}
