//! Shared spaces: signed batches checked op by op (`space_rules::authorize_op`), attribution columns, the `space` and
//! `member` entities, and what a shared space's snapshot carries (architecture `shared-spaces.md` § Who may write
//! what, § Membership, § Snapshots).

mod sync_db_support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bento_adapters::backup::trash::SQLiteTrashRepository;
use bento_adapters::repositories::assets::SQLiteAssetRepository;
use bento_adapters::sync::mapping::format_datetime;
use bento_adapters::sync::{AssetIndexData, SQLiteSnapshotSource, SQLiteSyncApplier, SQLiteSyncStateStore};
use bento_domain::assets::AssetKind;
use bento_domain::photo_layout::photo_folder_ids;
use bento_domain::photos::TimelineFilterSpec;
use bento_domain::space_rules::{MemberEntry, OpRefusal, Registry};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceRole, SpaceScope};
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_domain::sync_codec::b64url_encode;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};
use bento_ports::sync::{AttributionRow, EntityState, SignedApply, SnapshotSourcePort, SyncApplierPort, SyncApplyPort};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use sync_db_support::*;

const SPACE: &str = "spc_family";
const OWNER: i64 = 100;
const ANA: i64 = 200;
const LUIS: i64 = 300;
const PEER: &str = "dev_peer";

struct FixedClock;

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *NOW
    }
}

fn iso() -> String {
    format_datetime(&NOW)
}

fn hlc(ms: i64) -> String {
    format!("{ms:016}-000000-{PEER}")
}

fn op(entity: SyncEntity, entity_id: &str, at: i64, fields: Value) -> SyncOperation {
    SyncOperation {
        op_id: format!("op-{}-{entity_id}-{at}", entity.as_str()),
        hlc: hlc(at),
        device_id: PEER.to_string(),
        entity,
        entity_id: entity_id.to_string(),
        kind: SyncOpKind::Upsert,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

fn purge(entity: SyncEntity, entity_id: &str, at: i64) -> SyncOperation {
    SyncOperation {
        kind: SyncOpKind::Purge,
        ..op(entity, entity_id, at, json!({}))
    }
}

fn asset_fields() -> Value {
    json!({
        "kind": "image",
        "mode": "photos",
        "folder_id": null,
        "filename": "a.jpg",
        "original_filename": "a.jpg",
        "mime_type": "image/jpeg",
        "size_bytes": 10,
        "sha256": "a".repeat(64),
        "favorite": false,
        "created_at": iso(),
        "deleted_at": null,
    })
}

fn album_fields() -> Value {
    json!({"title": "Viaje", "created_at": iso(), "deleted_at": null})
}

fn blob_fields(asset_id: &str) -> Value {
    json!({"kind": "original", "size_bytes": 10, "encryption_mode": "none", "format_version": 1, "asset_id": asset_id})
}

fn key(seed: u8) -> String {
    b64url_encode(&[seed; 32])
}

fn member_fields(user_id: i64, role: &str) -> Value {
    json!({
        "name": format!("Persona {user_id}"),
        "username": format!("user{user_id}"),
        "role": role,
        "sign_pub": key(user_id as u8),
        "box_pub": key(user_id as u8 + 1),
        "key_version": 1,
        "added_at": iso(),
        "removed_at": null,
        "left_at": null,
    })
}

fn entry(user_id: i64, role: SpaceRole) -> MemberEntry {
    MemberEntry {
        user_id,
        role,
        sign_pub: vec![user_id as u8; 32],
        box_pub: vec![user_id as u8 + 1; 32],
        key_version: 1,
        removed: false,
        left: false,
    }
}

fn registry() -> Registry {
    Registry {
        space_id: SPACE.to_string(),
        owner_user_id: OWNER,
        members: BTreeMap::from([
            (OWNER, entry(OWNER, SpaceRole::Owner)),
            (ANA, entry(ANA, SpaceRole::Member)),
            (LUIS, entry(LUIS, SpaceRole::Member)),
        ]),
        owner_keys: BTreeMap::from([(1, vec![OWNER as u8; 32])]),
    }
}

fn setup() -> TestDb {
    let test = TestDb::new();
    set_capture(&test.db, "dev_local");
    test.exec(&format!(
        "INSERT INTO spaces (id, kind, name, color, role, owner_user_id, state, created_at, updated_at) \
         VALUES ('{SPACE}', 'shared', 'Familia', NULL, 'member', {OWNER}, 'active', '{now}', '{now}')",
        now = now_text()
    ));
    test
}

fn applier(test: &TestDb, space_id: &str) -> SQLiteSyncApplier {
    SQLiteSyncApplier::with_clock(test.db.clone(), space_id, None, None, fixed_ms(1_000), fixed_now())
}

async fn signed(test: &TestDb, batch: &str, signer: i64, operations: &[SyncOperation]) -> SignedApply {
    SyncApplierPort::apply_signed_batch(&applier(test, SPACE), batch, 1, operations, signer, &registry())
        .await
        .unwrap()
}

fn one(test: &TestDb, sql: &str) -> Option<String> {
    test.strings(sql).into_iter().next()
}

fn attribution_of(test: &TestDb, table: &str, id: &str) -> (Option<i64>, Option<i64>) {
    test.conn(|conn| {
        conn.query_row(
            &format!("SELECT added_by_user_id, deleted_by_user_id FROM {table} WHERE id = ?"),
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    })
}

fn refused(operation: &SyncOperation, reason: OpRefusal) -> Vec<(String, OpRefusal)> {
    vec![(operation.op_id.clone(), reason)]
}

fn purged_count(test: &TestDb, entity_id: &str) -> i64 {
    test.count(&format!(
        "SELECT count(*) FROM sync_purged WHERE space_id = '{SPACE}' AND entity_id = '{entity_id}'"
    ))
}

// Attribution ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_member_creating_an_asset_is_its_creator() {
    let test = setup();
    let result = signed(
        &test,
        "b1",
        ANA,
        &[op(SyncEntity::Asset, "asset_a", 10, asset_fields())],
    )
    .await;
    assert!(result.refused.is_empty());
    assert!(result.applied > 0);
    assert_eq!(attribution_of(&test, "assets", "asset_a"), (Some(ANA), None));
    assert_eq!(
        one(&test, "SELECT space_id FROM assets WHERE id = 'asset_a'").as_deref(),
        Some(SPACE)
    );

    // A later upsert from someone else never overwrites the creator, and op fields cannot forge it.
    signed(
        &test,
        "b2",
        LUIS,
        &[op(
            SyncEntity::Asset,
            "asset_a",
            11,
            json!({"filename": "b.jpg", "added_by_user_id": LUIS}),
        )],
    )
    .await;
    assert_eq!(attribution_of(&test, "assets", "asset_a"), (Some(ANA), None));
}

#[tokio::test]
async fn trash_and_restore_move_deleted_by_only_when_deleted_at_wins() {
    let test = setup();
    signed(
        &test,
        "b1",
        OWNER,
        &[op(SyncEntity::Asset, "asset_o", 10, asset_fields())],
    )
    .await;
    assert_eq!(attribution_of(&test, "assets", "asset_o"), (Some(OWNER), None));

    signed(
        &test,
        "b2",
        ANA,
        &[op(SyncEntity::Asset, "asset_o", 20, json!({"deleted_at": iso()}))],
    )
    .await;
    assert_eq!(attribution_of(&test, "assets", "asset_o"), (Some(OWNER), Some(ANA)));

    signed(
        &test,
        "b3",
        LUIS,
        &[op(SyncEntity::Asset, "asset_o", 30, json!({"deleted_at": null}))],
    )
    .await;
    assert_eq!(attribution_of(&test, "assets", "asset_o"), (Some(OWNER), None));
    assert_eq!(
        test.count("SELECT count(*) FROM assets WHERE id = 'asset_o' AND deleted_at IS NULL"),
        1
    );

    // A stale trash loses LWW: neither deleted_at nor deleted_by moves.
    signed(
        &test,
        "b4",
        ANA,
        &[op(SyncEntity::Asset, "asset_o", 25, json!({"deleted_at": iso()}))],
    )
    .await;
    assert_eq!(attribution_of(&test, "assets", "asset_o"), (Some(OWNER), None));

    // Folders and albums follow the same rule.
    signed(
        &test,
        "b5",
        ANA,
        &[
            op(
                SyncEntity::Folder,
                "folder_a",
                40,
                json!({"name": "Docs", "created_at": iso(), "deleted_at": iso()}),
            ),
            op(SyncEntity::Album, "album_a", 41, album_fields()),
        ],
    )
    .await;
    assert_eq!(attribution_of(&test, "folders", "folder_a"), (Some(ANA), Some(ANA)));
    assert_eq!(attribution_of(&test, "albums", "album_a"), (Some(ANA), None));
}

// Purges -----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn only_the_creator_or_the_owner_purges_an_asset() {
    let test = setup();
    signed(
        &test,
        "b1",
        ANA,
        &[
            op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
            op(SyncEntity::Asset, "asset_b", 11, asset_fields()),
        ],
    )
    .await;
    signed(
        &test,
        "b1l",
        LUIS,
        &[op(SyncEntity::Asset, "asset_l", 12, asset_fields())],
    )
    .await;

    let by_other = purge(SyncEntity::Asset, "asset_a", 20);
    let result = signed(&test, "b2", LUIS, std::slice::from_ref(&by_other)).await;
    assert_eq!(result.refused, refused(&by_other, OpRefusal::CreatorRequired));
    assert_eq!(result.applied, 0);
    assert_eq!(test.count("SELECT count(*) FROM assets WHERE id = 'asset_a'"), 1);
    assert_eq!(purged_count(&test, "asset_a"), 0);

    let by_creator = signed(&test, "b3", ANA, &[purge(SyncEntity::Asset, "asset_a", 21)]).await;
    assert!(by_creator.refused.is_empty());
    assert_eq!(test.count("SELECT count(*) FROM assets WHERE id = 'asset_a'"), 0);
    assert_eq!(purged_count(&test, "asset_a"), 1);

    let by_owner = signed(
        &test,
        "b4",
        OWNER,
        &[
            purge(SyncEntity::Asset, "asset_b", 22),
            purge(SyncEntity::Asset, "asset_l", 23),
        ],
    )
    .await;
    assert!(by_owner.refused.is_empty());
    assert_eq!(
        test.count("SELECT count(*) FROM assets WHERE id IN ('asset_b', 'asset_l')"),
        0
    );

    // An unknown entity has no known creator: only the owner may purge it.
    let unknown = purge(SyncEntity::Folder, "folder_unknown", 24);
    let result = signed(&test, "b5", ANA, std::slice::from_ref(&unknown)).await;
    assert_eq!(result.refused, refused(&unknown, OpRefusal::CreatorRequired));
}

#[tokio::test]
async fn child_purges_follow_the_creator_of_their_asset_or_album() {
    let test = setup();
    signed(
        &test,
        "b1",
        ANA,
        &[
            op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
            op(SyncEntity::Blob, "blob_a", 11, blob_fields("asset_a")),
            op(
                SyncEntity::Thumbnail,
                "thumb_a",
                12,
                json!({"asset_id": "asset_a", "blob_id": "blob_a"}),
            ),
            op(SyncEntity::Album, "album_a", 13, album_fields()),
        ],
    )
    .await;
    signed(
        &test,
        "b1l",
        LUIS,
        &[op(SyncEntity::Asset, "asset_l", 14, asset_fields())],
    )
    .await;
    signed(
        &test,
        "b1i",
        LUIS,
        &[op(
            SyncEntity::AlbumItem,
            "album_a:asset_l",
            15,
            json!({"album_id": "album_a", "asset_id": "asset_l"}),
        )],
    )
    .await;
    assert_eq!(
        test.count("SELECT count(*) FROM album_assets WHERE album_id = 'album_a'"),
        1
    );

    let ops = [
        purge(SyncEntity::Blob, "blob_a", 20),
        purge(SyncEntity::Thumbnail, "thumb_a", 21),
        purge(SyncEntity::AlbumItem, "album_a:asset_l", 22),
        purge(SyncEntity::AssetIndex, "asset_a", 23),
    ];
    let result = signed(&test, "b2", LUIS, &ops).await;
    assert_eq!(
        result.refused,
        ops.iter()
            .map(|operation| (operation.op_id.clone(), OpRefusal::CreatorRequired))
            .collect::<Vec<_>>()
    );
    assert_eq!(test.count("SELECT count(*) FROM blob_refs WHERE id = 'blob_a'"), 1);
    assert_eq!(test.count("SELECT count(*) FROM thumbnails WHERE id = 'thumb_a'"), 1);
    assert_eq!(
        test.count("SELECT count(*) FROM album_assets WHERE album_id = 'album_a'"),
        1
    );
    assert_eq!(
        test.count(&format!("SELECT count(*) FROM sync_purged WHERE space_id = '{SPACE}'")),
        0
    );

    let result = signed(
        &test,
        "b3",
        ANA,
        &[
            purge(SyncEntity::Blob, "blob_a", 30),
            purge(SyncEntity::Thumbnail, "thumb_a", 31),
        ],
    )
    .await;
    assert!(result.refused.is_empty());
    assert_eq!(test.count("SELECT count(*) FROM blob_refs WHERE id = 'blob_a'"), 0);
    assert_eq!(test.count("SELECT count(*) FROM thumbnails WHERE id = 'thumb_a'"), 0);

    // The album item belongs to Ana's album: Luis (who added it) may not purge it, Ana and the owner may.
    let result = signed(
        &test,
        "b4",
        OWNER,
        &[purge(SyncEntity::AlbumItem, "album_a:asset_l", 32)],
    )
    .await;
    assert!(result.refused.is_empty());
    assert_eq!(
        test.count("SELECT count(*) FROM album_assets WHERE album_id = 'album_a'"),
        0
    );
}

#[tokio::test]
async fn a_member_cannot_repoint_another_members_blob_or_thumbnail_to_purge_it() {
    let test = setup();
    signed(
        &test,
        "b1",
        ANA,
        &[
            op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
            op(SyncEntity::Blob, "blob_a", 11, blob_fields("asset_a")),
            op(
                SyncEntity::Thumbnail,
                "thumb_a",
                12,
                json!({"asset_id": "asset_a", "blob_id": "blob_a"}),
            ),
        ],
    )
    .await;
    signed(
        &test,
        "b2",
        LUIS,
        &[op(SyncEntity::Asset, "asset_l", 13, asset_fields())],
    )
    .await;

    // Re-point Ana's rows at Luis's asset, then purge them as "their creator": same batch and a later one.
    let repoint_blob = op(SyncEntity::Blob, "blob_a", 20, json!({"asset_id": "asset_l"}));
    let repoint_thumb = op(SyncEntity::Thumbnail, "thumb_a", 21, json!({"asset_id": "asset_l"}));
    let purges = [
        purge(SyncEntity::Blob, "blob_a", 22),
        purge(SyncEntity::Thumbnail, "thumb_a", 23),
    ];
    let mut ops = vec![repoint_blob.clone(), repoint_thumb.clone()];
    ops.extend(purges.iter().cloned());
    let result = signed(&test, "b3", LUIS, &ops).await;
    assert_eq!(
        result.refused,
        vec![
            (repoint_blob.op_id.clone(), OpRefusal::Immutable),
            (repoint_thumb.op_id.clone(), OpRefusal::Immutable),
            (purges[0].op_id.clone(), OpRefusal::CreatorRequired),
            (purges[1].op_id.clone(), OpRefusal::CreatorRequired),
        ]
    );
    let later = signed(&test, "b4", LUIS, &purges).await;
    assert_eq!(later.refused.len(), 2);
    assert_eq!(
        one(&test, "SELECT asset_id FROM blob_refs WHERE id = 'blob_a'").as_deref(),
        Some("asset_a")
    );
    assert_eq!(
        one(&test, "SELECT asset_id FROM thumbnails WHERE id = 'thumb_a'").as_deref(),
        Some("asset_a")
    );
    assert_eq!(purged_count(&test, "blob_a"), 0);
    assert_eq!(purged_count(&test, "thumb_a"), 0);

    // Ana may move them to another item of theirs, and the owner to any.
    let by_ana = [
        op(SyncEntity::Asset, "asset_a2", 30, asset_fields()),
        op(SyncEntity::Thumbnail, "thumb_a", 31, json!({"asset_id": "asset_a2"})),
    ];
    assert!(signed(&test, "b6", ANA, &by_ana).await.refused.is_empty());
    assert_eq!(
        one(&test, "SELECT asset_id FROM thumbnails WHERE id = 'thumb_a'").as_deref(),
        Some("asset_a2")
    );
    let by_owner = op(SyncEntity::Blob, "blob_a", 32, json!({"asset_id": "asset_l"}));
    assert!(signed(&test, "b7", OWNER, &[by_owner]).await.refused.is_empty());
}

/// The other direction: a file of one's own put under somebody else's item would be what everybody opens there. Before
/// that item arrives too, so that a device that gets things in another order ends the same.
#[tokio::test]
async fn a_member_cannot_put_their_own_file_under_another_members_asset() {
    let preview = |asset_id: &str| {
        let mut fields = blob_fields(asset_id);
        fields["kind"] = json!("preview");
        fields
    };
    let theirs = [op(SyncEntity::Asset, "asset_a", 10, asset_fields())];
    let own = [
        op(SyncEntity::Asset, "asset_l", 11, asset_fields()),
        op(SyncEntity::Blob, "blob_l", 12, blob_fields("asset_l")),
        op(SyncEntity::Blob, "blob_p", 13, preview("asset_l")),
        op(
            SyncEntity::Thumbnail,
            "thumb_l",
            14,
            json!({"asset_id": "asset_l", "blob_id": "blob_p"}),
        ),
    ];
    let attacks = [
        op(SyncEntity::Blob, "blob_l", 20, json!({"asset_id": "asset_a"})),
        op(SyncEntity::Blob, "blob_l", 21, blob_fields("asset_a")),
        op(
            SyncEntity::Blob,
            "blob_p",
            22,
            json!({"asset_id": "asset_a", "kind": "original"}),
        ),
        op(SyncEntity::Thumbnail, "thumb_l", 23, json!({"asset_id": "asset_a"})),
        op(SyncEntity::Blob, "blob_new", 24, blob_fields("asset_a")),
    ];
    let refused: Vec<_> = attacks
        .iter()
        .map(|attack| (attack.op_id.clone(), OpRefusal::Immutable))
        .collect();
    for item_first in [true, false] {
        let test = setup();
        if item_first {
            assert!(signed(&test, "b1", ANA, &theirs).await.refused.is_empty());
        }
        assert!(signed(&test, "b2", LUIS, &own).await.refused.is_empty());
        assert_eq!(
            signed(&test, "b3", LUIS, &attacks).await.refused,
            refused,
            "{item_first}"
        );
        if !item_first {
            assert!(signed(&test, "b1", ANA, &theirs).await.refused.is_empty());
        }
        for table in ["blob_refs", "thumbnails"] {
            let moved = format!("SELECT count(*) FROM {table} WHERE asset_id = 'asset_a'");
            assert_eq!(test.count(&moved), 0, "{table} {item_first}");
        }
        // A preview somebody made does not become the original of an item that is not theirs either.
        let made = op(SyncEntity::Blob, "blob_q", 30, preview("asset_a"));
        assert!(signed(&test, "b4", LUIS, &[made]).await.refused.is_empty());
        let promoted = op(SyncEntity::Blob, "blob_q", 31, json!({"kind": "original"}));
        assert_eq!(signed(&test, "b5", LUIS, &[promoted]).await.refused.len(), 1);

        // The owner may, and whoever added both items too.
        let by_owner = op(SyncEntity::Blob, "blob_l", 40, json!({"asset_id": "asset_a"}));
        assert!(signed(&test, "b6", OWNER, &[by_owner]).await.refused.is_empty());
    }
}

#[tokio::test]
async fn a_member_cannot_rewrite_the_content_of_another_members_asset() {
    let test = setup();
    let parts = json!([{"index": 0, "channel_id": -1001, "message_id": 7, "size_bytes": 10}]);
    let mut blob = blob_fields("asset_a");
    blob["parts"] = parts;
    blob["sha256"] = json!("b".repeat(64));
    blob["key_epoch"] = json!(1);
    let thumb = json!({"asset_id": "asset_a", "blob_id": "blob_a", "width": 10, "height": 10});
    let created = signed(
        &test,
        "b1",
        ANA,
        &[
            op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
            op(SyncEntity::Blob, "blob_a", 11, blob),
            op(SyncEntity::Thumbnail, "thumb_a", 12, thumb),
        ],
    )
    .await;
    assert!(created.refused.is_empty());
    let parts_of_a = "SELECT count(*) FROM blob_parts WHERE blob_ref_id = 'blob_a' AND message_id = 7";
    assert_eq!(test.count(parts_of_a), 1);

    let blob_with_kind = |kind: Option<Value>| {
        let mut fields = blob_fields("asset_a");
        let object = fields.as_object_mut().unwrap();
        object.remove("kind");
        if let Some(kind) = kind {
            object.insert("kind".into(), kind);
        }
        fields
    };
    let attacks = [
        op(SyncEntity::Blob, "blob_a", 20, json!({"parts": []})),
        op(SyncEntity::Blob, "blob_a", 21, json!({"sha256": "c".repeat(64)})),
        op(SyncEntity::Blob, "blob_a", 22, json!({"key_epoch": 9})),
        op(SyncEntity::Thumbnail, "thumb_a", 23, json!({"blob_id": "blob_x"})),
        op(SyncEntity::Asset, "asset_a", 24, json!({"sha256": "c".repeat(64)})),
        op(SyncEntity::Asset, "asset_a", 25, json!({"size_bytes": 1})),
        op(SyncEntity::Asset, "asset_a", 26, json!({"kind": "video"})),
        op(SyncEntity::Asset, "asset_a", 27, json!({"mime_type": "text/html"})),
        op(SyncEntity::Asset, "asset_a", 28, json!({"motion_video_bytes": 4})),
        // The newest original of an asset is the one every device opens.
        op(SyncEntity::Blob, "blob_l", 29, blob_fields("asset_a")),
        // A new blob whose `kind` is absent or unreadable is stored as an original too.
        op(SyncEntity::Blob, "blob_l1", 290, blob_with_kind(None)),
        op(SyncEntity::Blob, "blob_l2", 291, blob_with_kind(Some(Value::Null))),
        op(SyncEntity::Blob, "blob_l3", 292, blob_with_kind(Some(json!(7)))),
    ];
    let result = signed(&test, "b2", LUIS, &attacks).await;
    let refused: Vec<_> = attacks
        .iter()
        .map(|attack| (attack.op_id.clone(), OpRefusal::Immutable))
        .collect();
    assert_eq!(result.refused, refused);
    assert_eq!(test.count(parts_of_a), 1);
    assert_eq!(test.count("SELECT count(*) FROM blob_refs"), 1);
    assert_eq!(
        one(&test, "SELECT sha256 FROM blob_refs WHERE id = 'blob_a'"),
        Some("b".repeat(64))
    );
    assert_eq!(
        one(&test, "SELECT sha256 FROM assets WHERE id = 'asset_a'"),
        Some("a".repeat(64))
    );

    // Organizing the library stays open to everyone, also in an op that repeats the content fields unchanged, and so
    // do the previews and thumbnails another member's device makes.
    let mut full = asset_fields();
    full["filename"] = json!("b.jpg");
    full["favorite"] = json!(true);
    let mut preview = blob_fields("asset_a");
    preview["kind"] = json!("preview");
    let organized = [
        op(SyncEntity::Asset, "asset_a", 30, full),
        op(SyncEntity::Asset, "asset_a", 31, json!({"deleted_at": iso()})),
        op(
            SyncEntity::Asset,
            "asset_a",
            32,
            json!({"deleted_at": null, "rotation": 90}),
        ),
        op(SyncEntity::Asset, "asset_a", 33, json!({"thumbhash": "abcd"})),
        op(SyncEntity::Album, "album_l", 34, album_fields()),
        op(
            SyncEntity::AlbumItem,
            "album_l:asset_a",
            35,
            json!({"album_id": "album_l", "asset_id": "asset_a", "removed": false}),
        ),
        op(SyncEntity::Blob, "blob_p", 36, preview),
        op(
            SyncEntity::Thumbnail,
            "thumb_l",
            37,
            json!({"asset_id": "asset_a", "blob_id": "blob_p", "width": 5, "height": 5}),
        ),
    ];
    assert!(signed(&test, "b3", LUIS, &organized).await.refused.is_empty());
    assert_eq!(
        one(&test, "SELECT filename FROM assets WHERE id = 'asset_a'").as_deref(),
        Some("b.jpg")
    );

    // Its creator may still repair it (a re-upload), and so may the owner.
    let moved = |message_id: i64| json!({"parts": [{"index": 0, "channel_id": -1001, "message_id": message_id, "size_bytes": 10}]});
    for (batch, signer, at, message_id) in [("b4", ANA, 40, 8), ("b5", OWNER, 41, 9)] {
        let repair = op(SyncEntity::Blob, "blob_a", at, moved(message_id));
        assert!(signed(&test, batch, signer, &[repair]).await.refused.is_empty());
        assert_eq!(
            test.count(&format!(
                "SELECT count(*) FROM blob_parts WHERE message_id = {message_id}"
            )),
            1
        );
    }
}

#[tokio::test]
async fn a_member_may_create_and_purge_in_the_same_batch() {
    let test = setup();
    let result = signed(
        &test,
        "b1",
        ANA,
        &[
            purge(SyncEntity::Asset, "asset_a", 11),
            op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
        ],
    )
    .await;
    assert!(result.refused.is_empty());
    assert_eq!(test.count("SELECT count(*) FROM assets WHERE id = 'asset_a'"), 0);
    assert_eq!(purged_count(&test, "asset_a"), 1);
}

#[tokio::test]
async fn refused_ops_leave_no_clocks_and_the_batch_is_applied_once() {
    let test = setup();
    let ops = [
        op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
        op(
            SyncEntity::Device,
            "dev_x",
            11,
            json!({"name": "Tablet", "platform": "android", "public_key": "pk"}),
        ),
        op(SyncEntity::SpaceMembership, SPACE, 12, json!({"name": "Familia"})),
        op(SyncEntity::SpaceInvite, "inv_1", 13, json!({"state": "open"})),
    ];
    let result = signed(&test, "b1", ANA, &ops).await;
    assert_eq!(
        result.refused,
        ops[1..]
            .iter()
            .map(|operation| (operation.op_id.clone(), OpRefusal::WrongSpace))
            .collect::<Vec<_>>()
    );
    assert_eq!(test.count("SELECT count(*) FROM devices"), 0);
    assert_eq!(
        test.count(
            "SELECT count(*) FROM sync_field_clocks WHERE entity IN ('device', 'space_membership', 'space_invite')"
        ),
        0
    );
    assert_eq!(signed(&test, "b1", ANA, &ops).await, SignedApply::default());
    assert_eq!(
        test.count(&format!(
            "SELECT count(*) FROM sync_applied_batches WHERE space_id = '{SPACE}'"
        )),
        1
    );
}

// Members and the space row ----------------------------------------------------------------------------------

#[tokio::test]
async fn only_the_owner_creates_member_rows() {
    let test = setup();
    let by_member = op(SyncEntity::Member, &LUIS.to_string(), 9, member_fields(LUIS, "member"));
    let result = signed(&test, "b0", ANA, std::slice::from_ref(&by_member)).await;
    assert_eq!(result.refused, refused(&by_member, OpRefusal::OwnerRequired));
    assert_eq!(test.count("SELECT count(*) FROM space_members"), 0);
    assert_eq!(
        test.count("SELECT count(*) FROM sync_field_clocks WHERE entity = 'member'"),
        0
    );

    let result = signed(
        &test,
        "b1",
        OWNER,
        &[
            op(
                SyncEntity::Member,
                &OWNER.to_string(),
                10,
                member_fields(OWNER, "owner"),
            ),
            op(SyncEntity::Member, &ANA.to_string(), 11, member_fields(ANA, "member")),
        ],
    )
    .await;
    assert!(result.refused.is_empty());
    assert_eq!(result.applied, 18);
    assert_eq!(
        one(
            &test,
            &format!(
                "SELECT name || '|' || username || '|' || role || '|' || sign_pub || '|' || box_pub || '|' || \
                 key_version || '|' || added_at FROM space_members WHERE space_id = '{SPACE}' AND user_id = {ANA}"
            )
        ),
        Some(format!(
            "Persona {ANA}|user{ANA}|member|{}|{}|1|{}",
            key(ANA as u8),
            key(ANA as u8 + 1),
            now_text()
        ))
    );
    assert_eq!(
        test.count(&format!(
            "SELECT count(*) FROM sync_field_clocks WHERE space_id = '{SPACE}' AND entity = 'member' \
             AND entity_id = '{ANA}'"
        )),
        9
    );
}

#[tokio::test]
async fn member_fields_follow_who_may_write_them() {
    let test = setup();
    signed(
        &test,
        "b1",
        OWNER,
        &[
            op(
                SyncEntity::Member,
                &OWNER.to_string(),
                10,
                member_fields(OWNER, "owner"),
            ),
            op(SyncEntity::Member, &ANA.to_string(), 11, member_fields(ANA, "member")),
            op(SyncEntity::Member, &LUIS.to_string(), 12, member_fields(LUIS, "member")),
        ],
    )
    .await;
    let name_of = |user_id: i64| {
        one(
            &test,
            &format!("SELECT name FROM space_members WHERE user_id = {user_id}"),
        )
    };

    let own_name = op(SyncEntity::Member, &ANA.to_string(), 20, json!({"name": "Ana"}));
    let other_name = op(SyncEntity::Member, &LUIS.to_string(), 21, json!({"name": "Lucho"}));
    let result = signed(&test, "b2", ANA, &[own_name, other_name.clone()]).await;
    assert_eq!(result.refused, refused(&other_name, OpRefusal::SelfRequired));
    assert_eq!(name_of(ANA).as_deref(), Some("Ana"));
    assert_eq!(name_of(LUIS), Some(format!("Persona {LUIS}")));

    let other_left = op(SyncEntity::Member, &LUIS.to_string(), 30, json!({"left_at": iso()}));
    let result = signed(&test, "b3", OWNER, std::slice::from_ref(&other_left)).await;
    assert_eq!(result.refused, refused(&other_left, OpRefusal::SelfRequired));
    let own_left = op(SyncEntity::Member, &LUIS.to_string(), 31, json!({"left_at": iso()}));
    assert!(signed(&test, "b4", LUIS, &[own_left]).await.refused.is_empty());
    assert_eq!(
        test.count(&format!(
            "SELECT count(*) FROM space_members WHERE user_id = {LUIS} AND left_at IS NOT NULL"
        )),
        1
    );

    let rekey = op(SyncEntity::Member, &ANA.to_string(), 40, json!({"sign_pub": key(9)}));
    let result = signed(&test, "b5", OWNER, std::slice::from_ref(&rekey)).await;
    assert_eq!(result.refused, refused(&rekey, OpRefusal::Immutable));
    assert_eq!(
        one(
            &test,
            &format!("SELECT sign_pub FROM space_members WHERE user_id = {ANA}")
        ),
        Some(key(ANA as u8))
    );

    let member_purge = purge(SyncEntity::Member, &ANA.to_string(), 41);
    let result = signed(&test, "b6", OWNER, std::slice::from_ref(&member_purge)).await;
    assert_eq!(result.refused, refused(&member_purge, OpRefusal::Immutable));
    assert_eq!(test.count("SELECT count(*) FROM space_members"), 3);
}

#[tokio::test]
async fn only_the_owner_writes_the_space_row() {
    let test = setup();
    let by_member = op(SyncEntity::Space, SPACE, 10, json!({"name": "Mía"}));
    let result = signed(&test, "b1", ANA, std::slice::from_ref(&by_member)).await;
    assert_eq!(result.refused, refused(&by_member, OpRefusal::OwnerRequired));
    assert_eq!(
        one(&test, "SELECT name FROM spaces WHERE id = 'spc_family'").as_deref(),
        Some("Familia")
    );

    let result = signed(
        &test,
        "b2",
        OWNER,
        &[op(
            SyncEntity::Space,
            SPACE,
            11,
            json!({"name": "Casa", "color": "#ff8800", "deleted_at": iso()}),
        )],
    )
    .await;
    assert!(result.refused.is_empty());
    assert_eq!(result.applied, 3);
    assert_eq!(
        one(&test, "SELECT name || '|' || color FROM spaces WHERE id = 'spc_family'").as_deref(),
        Some("Casa|#ff8800")
    );
    assert_eq!(
        one(
            &test,
            "SELECT value FROM space_sync_state WHERE space_id = 'spc_family' AND key = 'space.deleted_at'"
        ),
        Some(iso())
    );

    // Restoring clears the state key; a space op naming another space is refused.
    signed(
        &test,
        "b3",
        OWNER,
        &[op(SyncEntity::Space, SPACE, 12, json!({"deleted_at": null}))],
    )
    .await;
    assert_eq!(
        test.count("SELECT count(*) FROM space_sync_state WHERE space_id = 'spc_family' AND key = 'space.deleted_at'"),
        0
    );
    let elsewhere = op(SyncEntity::Space, "spc_other", 13, json!({"name": "Otra"}));
    let result = signed(&test, "b4", OWNER, std::slice::from_ref(&elsewhere)).await;
    assert_eq!(result.refused, refused(&elsewhere, OpRefusal::WrongSpace));
}

#[tokio::test]
async fn space_fields_keep_their_clocks_before_the_space_is_mounted() {
    let test = setup();
    test.exec("DELETE FROM spaces");
    let result = signed(
        &test,
        "b1",
        OWNER,
        &[op(SyncEntity::Space, SPACE, 10, json!({"name": "Casa"}))],
    )
    .await;
    assert!(result.refused.is_empty());
    assert_eq!(test.count("SELECT count(*) FROM spaces"), 0);
    assert_eq!(
        test.count("SELECT count(*) FROM sync_field_clocks WHERE entity = 'space' AND entity_id = 'spc_family'"),
        1
    );
}

// The personal space -----------------------------------------------------------------------------------------

#[tokio::test]
async fn the_personal_space_ignores_member_and_space_ops_and_refuses_signed_batches() {
    let test = setup();
    let applied = SyncApplyPort::apply_batch(
        &applier(&test, PERSONAL_SPACE_ID),
        "b1",
        1,
        &[
            op(SyncEntity::Member, &ANA.to_string(), 10, member_fields(ANA, "member")),
            op(SyncEntity::Space, PERSONAL_SPACE_ID, 11, json!({"name": "Mío"})),
            op(SyncEntity::SpaceMembership, SPACE, 12, json!({"name": "Familia"})),
            purge(SyncEntity::Member, &ANA.to_string(), 13),
        ],
    )
    .await
    .unwrap();
    assert_eq!(applied, 0);
    assert_eq!(test.count("SELECT count(*) FROM space_members"), 0);
    assert_eq!(test.count("SELECT count(*) FROM sync_field_clocks"), 0);
    assert_eq!(test.count("SELECT count(*) FROM sync_purged"), 0);

    let refused = SyncApplierPort::apply_signed_batch(
        &applier(&test, PERSONAL_SPACE_ID),
        "b2",
        1,
        &[op(SyncEntity::Asset, "asset_a", 20, asset_fields())],
        OWNER,
        &registry(),
    )
    .await;
    assert!(refused.is_err());
}

// Snapshots --------------------------------------------------------------------------------------------------

fn index(test: &TestDb) -> Arc<AssetIndexData> {
    Arc::new(AssetIndexData::new(
        test.db.clone(),
        Arc::new(FixedClock),
        None,
        None,
        None,
    ))
}

async fn seeded() -> TestDb {
    let test = setup();
    signed(
        &test,
        "b1",
        OWNER,
        &[
            op(
                SyncEntity::Space,
                SPACE,
                5,
                json!({"name": "Familia", "deleted_at": null}),
            ),
            op(SyncEntity::Member, &OWNER.to_string(), 6, member_fields(OWNER, "owner")),
            op(SyncEntity::Member, &ANA.to_string(), 7, member_fields(ANA, "member")),
        ],
    )
    .await;
    signed(
        &test,
        "b2",
        ANA,
        &[op(SyncEntity::Asset, "asset_a", 10, asset_fields())],
    )
    .await;
    signed(
        &test,
        "b3",
        LUIS,
        &[op(SyncEntity::Asset, "asset_a", 11, json!({"deleted_at": iso()}))],
    )
    .await;
    test
}

#[tokio::test]
async fn a_shared_snapshot_carries_the_space_row_members_and_attribution() {
    let test = seeded().await;
    let source = SQLiteSnapshotSource::new(test.db.clone(), index(&test), SPACE);
    let states: Vec<EntityState> = source.iter_states().map(|state| state.unwrap()).collect().await;

    let space = states.iter().find(|state| state.entity == SyncEntity::Space).unwrap();
    assert_eq!(space.entity_id, SPACE);
    assert_eq!(
        Value::Object(space.fields.clone()),
        json!({"name": "Familia", "color": null, "created_at": iso(), "deleted_at": null})
    );
    assert_eq!(
        space.clocks.keys().cloned().collect::<Vec<_>>(),
        vec!["deleted_at", "name"]
    );

    let members: Vec<&EntityState> = states
        .iter()
        .filter(|state| state.entity == SyncEntity::Member)
        .collect();
    assert_eq!(
        members.iter().map(|state| state.entity_id.as_str()).collect::<Vec<_>>(),
        vec![OWNER.to_string(), ANA.to_string()]
    );
    assert_eq!(Value::Object(members[1].fields.clone()), member_fields(ANA, "member"));
    assert_eq!(members[1].clocks.len(), 9);
    assert!(members[1].clocks.values().all(|clock| *clock == hlc(7)));

    assert_eq!(
        SnapshotSourcePort::attribution(&source).await.unwrap(),
        vec![AttributionRow {
            entity: SyncEntity::Asset,
            entity_id: "asset_a".to_string(),
            added_by: Some(ANA),
            deleted_by: Some(LUIS),
        }]
    );

    let personal = SQLiteSnapshotSource::new(test.db.clone(), index(&test), PERSONAL_SPACE_ID);
    let states: Vec<EntityState> = personal.iter_states().map(|state| state.unwrap()).collect().await;
    assert!(
        states
            .iter()
            .all(|state| !matches!(state.entity, SyncEntity::Space | SyncEntity::Member))
    );
    assert!(SnapshotSourcePort::attribution(&personal).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_shared_snapshot_applies_members_space_and_attribution_on_another_device() {
    let source_db = seeded().await;
    let source = SQLiteSnapshotSource::new(source_db.db.clone(), index(&source_db), SPACE);
    let states: Vec<EntityState> = source.iter_states().map(|state| state.unwrap()).collect().await;
    let attribution = SnapshotSourcePort::attribution(&source).await.unwrap();

    let test = setup();
    let target = applier(&test, SPACE);
    let applied = SyncApplyPort::apply_snapshot(&target, stream::iter(states.into_iter().map(Ok)).boxed(), &[], None)
        .await
        .unwrap();
    assert!(applied > 0);
    // The asset has no remote original, so it is not in the snapshot: this device got it from a batch.
    SyncApplyPort::apply_batch(
        &target,
        "b-asset",
        2,
        &[op(SyncEntity::Asset, "asset_a", 10, asset_fields())],
    )
    .await
    .unwrap();
    SyncApplierPort::apply_attribution(
        &target,
        &[
            attribution[0].clone(),
            AttributionRow {
                entity: SyncEntity::Folder,
                entity_id: "folder_missing".to_string(),
                added_by: Some(ANA),
                deleted_by: None,
            },
        ],
    )
    .await
    .unwrap();

    assert_eq!(
        test.count("SELECT count(*) FROM space_members WHERE space_id = 'spc_family'"),
        2
    );
    assert_eq!(
        one(
            &test,
            &format!("SELECT role FROM space_members WHERE user_id = {OWNER}")
        )
        .as_deref(),
        Some("owner")
    );
    assert_eq!(
        test.count("SELECT count(*) FROM sync_field_clocks WHERE space_id = 'spc_family' AND entity = 'member'"),
        18
    );
    assert_eq!(attribution_of(&test, "assets", "asset_a"), (Some(ANA), Some(LUIS)));
    assert_eq!(test.count("SELECT count(*) FROM folders"), 0);
}

#[tokio::test]
async fn apply_attribution_touches_only_rows_of_its_space() {
    let test = setup();
    test.write(|session| add_asset(session, "asset_p"));
    let row = AttributionRow {
        entity: SyncEntity::Asset,
        entity_id: "asset_p".to_string(),
        added_by: Some(ANA),
        deleted_by: Some(LUIS),
    };
    SyncApplierPort::apply_attribution(&applier(&test, SPACE), std::slice::from_ref(&row))
        .await
        .unwrap();
    SyncApplierPort::apply_attribution(&applier(&test, PERSONAL_SPACE_ID), &[row])
        .await
        .unwrap();
    assert_eq!(attribution_of(&test, "assets", "asset_p"), (None, None));
}

// Capture marker ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_shared_space_keeps_its_own_capture_marker() {
    let test = setup();
    let value = r#"{"vault_id": "spc_family", "device_id": "dev_local"}"#;
    let store = SQLiteSyncStateStore::for_space(test.db.clone(), SPACE);
    store.set_value("capture", value).await.unwrap();
    assert_eq!(store.get_value("capture").await.unwrap().as_deref(), Some(value));
    assert_eq!(
        one(
            &test,
            "SELECT value FROM space_sync_state WHERE space_id = 'spc_family' AND key = 'capture'"
        )
        .as_deref(),
        Some(value)
    );
    // The personal marker in `sync_state` is untouched.
    assert_eq!(
        one(&test, "SELECT value FROM sync_state WHERE key = 'capture'"),
        Some(json!({"vault_id": "vlt_t", "device_id": "dev_local"}).to_string())
    );
    store.delete_value("capture").await.unwrap();
    assert_eq!(store.get_value("capture").await.unwrap(), None);
    assert!(
        SQLiteSyncStateStore::new(test.db.clone())
            .get_value("capture")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn own_writes_are_applied_and_queued_in_one_transaction_or_not_at_all() {
    let test = setup();
    let applier = applier(&test, SPACE);
    let outbox_rows =
        |test: &TestDb| test.count(&format!("SELECT count(*) FROM sync_outbox WHERE space_id = '{SPACE}'"));
    signed(
        &test,
        "b0",
        ANA,
        &[op(SyncEntity::Asset, "asset_a", 10, asset_fields())],
    )
    .await;

    // Luis's batch: a new folder plus a purge of Ana's asset he may not do. Nothing is applied or queued.
    let folder = op(
        SyncEntity::Folder,
        "folder_l",
        20,
        json!({"name": "L", "created_at": iso()}),
    );
    let forbidden = purge(SyncEntity::Asset, "asset_a", 21);
    let result = applier
        .apply_and_record_signed_batch("b1", &[folder.clone(), forbidden.clone()], LUIS, &registry())
        .await
        .unwrap();
    assert_eq!(result.refused, refused(&forbidden, OpRefusal::CreatorRequired));
    assert_eq!(result.applied, 0);
    assert_eq!(test.count("SELECT count(*) FROM folders WHERE id = 'folder_l'"), 0);
    assert_eq!(outbox_rows(&test), 0);
    assert_eq!(
        test.count(&format!(
            "SELECT count(*) FROM sync_applied_batches WHERE space_id = '{SPACE}' AND batch_id = 'b1'"
        )),
        0
    );

    // Accepted: applied (with attribution) and queued together.
    let result = applier
        .apply_and_record_signed_batch("b2", std::slice::from_ref(&folder), LUIS, &registry())
        .await
        .unwrap();
    assert!(result.refused.is_empty());
    assert_eq!(test.count("SELECT count(*) FROM folders WHERE id = 'folder_l'"), 1);
    assert_eq!(attribution_of(&test, "folders", "folder_l").0, Some(LUIS));
    assert_eq!(outbox_rows(&test), 1);
    assert_eq!(
        one(&test, "SELECT op_id FROM sync_outbox").as_deref(),
        Some(folder.op_id.as_str())
    );
}

#[tokio::test]
async fn the_authors_own_device_knows_who_added_what_it_captured() {
    let test = setup();
    let applier = applier(&test, SPACE);
    let creation = op(SyncEntity::Asset, "asset_a", 10, asset_fields());
    assert!(
        signed(&test, "b1", ANA, std::slice::from_ref(&creation))
            .await
            .refused
            .is_empty()
    );
    let blob = op(SyncEntity::Blob, "blob_a", 11, blob_fields("asset_a"));
    assert!(signed(&test, "b2", ANA, &[blob]).await.refused.is_empty());
    // As a row captured on Ana's own device: no author yet.
    let row = |added_by| AttributionRow {
        entity: SyncEntity::Asset,
        entity_id: "asset_a".into(),
        added_by,
        deleted_by: None,
    };
    applier.apply_attribution(&[row(None)]).await.unwrap();

    // An edit claims nothing; the op that creates the row does.
    let edit = op(SyncEntity::Asset, "asset_a", 12, json!({"favorite": true}));
    applier.record_own_creations(&[edit], ANA).await.unwrap();
    assert_eq!(attribution_of(&test, "assets", "asset_a").0, None);
    applier
        .record_own_creations(std::slice::from_ref(&creation), ANA)
        .await
        .unwrap();
    assert_eq!(attribution_of(&test, "assets", "asset_a").0, Some(ANA));

    // Ana's other device may repair the original, and nobody can take the asset over.
    let repaired = op(SyncEntity::Blob, "blob_a", 20, json!({"sha256": "d".repeat(64)}));
    assert!(signed(&test, "b3", ANA, &[repaired]).await.refused.is_empty());
    applier.record_own_creations(&[creation], LUIS).await.unwrap();
    assert_eq!(attribution_of(&test, "assets", "asset_a").0, Some(ANA));

    // Who trashed it: the person whose op decides `deleted_at`, and nobody once it is restored.
    let trash = op(SyncEntity::Asset, "asset_a", 30, json!({"deleted_at": iso()}));
    assert!(
        signed(&test, "b4", LUIS, std::slice::from_ref(&trash))
            .await
            .refused
            .is_empty()
    );
    applier.apply_attribution(&[row(Some(ANA))]).await.unwrap();
    let stale = op(SyncEntity::Asset, "asset_a", 29, json!({"deleted_at": iso()}));
    applier.record_own_creations(&[stale], ANA).await.unwrap();
    assert_eq!(attribution_of(&test, "assets", "asset_a").1, None);
    applier.record_own_creations(&[trash], LUIS).await.unwrap();
    assert_eq!(attribution_of(&test, "assets", "asset_a").1, Some(LUIS));
    let restore = op(SyncEntity::Asset, "asset_a", 31, json!({"deleted_at": null}));
    assert!(
        signed(&test, "b5", ANA, std::slice::from_ref(&restore))
            .await
            .refused
            .is_empty()
    );
    applier
        .apply_attribution(&[AttributionRow {
            deleted_by: Some(LUIS),
            ..row(Some(ANA))
        }])
        .await
        .unwrap();
    applier.record_own_creations(&[restore], ANA).await.unwrap();
    assert_eq!(attribution_of(&test, "assets", "asset_a").1, None);
}

/// A dated folder: every device makes it with the same id.
fn month(at: i64) -> SyncOperation {
    let fields = json!({"name": "2026-11 noviembre", "parent_id": null, "created_at": iso(), "deleted_at": null});
    op(SyncEntity::Folder, "folder_month", at, fields)
}

/// The folder as this device made it, with the clocks of `month(at)`.
fn own_month(test: &TestDb, at: i64) {
    let now = now_text();
    test.exec(&format!(
        "INSERT INTO folders (id, name, created_at, updated_at, space_id) \
         VALUES ('folder_month', '2026-11 noviembre', '{now}', '{now}', '{SPACE}')"
    ));
    for field in ["name", "parent_id", "created_at", "deleted_at"] {
        test.exec(&format!(
            "INSERT INTO sync_field_clocks (space_id, entity, entity_id, field, hlc) \
             VALUES ('{SPACE}', 'folder', 'folder_month', '{field}', '{}')",
            hlc(at)
        ));
    }
}

#[tokio::test]
async fn the_first_creation_in_the_channel_names_the_creator_on_every_device() {
    // Ana's batch comes first. Luis made the folder too, before or after her by the clock.
    for own_clock in [5, 50] {
        let luis = setup();
        own_month(&luis, own_clock);
        // An edit says nothing about who created it.
        let edit = op(SyncEntity::Folder, "folder_month", 60, json!({"name": "Noviembre"}));
        assert!(signed(&luis, "b0", OWNER, &[edit]).await.refused.is_empty());
        assert_eq!(attribution_of(&luis, "folders", "folder_month").0, None);

        assert!(signed(&luis, "b1", ANA, &[month(10)]).await.refused.is_empty());
        assert_eq!(attribution_of(&luis, "folders", "folder_month").0, Some(ANA));
        applier(&luis, SPACE)
            .record_own_creations(&[month(own_clock)], LUIS)
            .await
            .unwrap();
        assert_eq!(attribution_of(&luis, "folders", "folder_month").0, Some(ANA));

        // Another device, which had no folder, agrees: Luis may not purge it, Ana may.
        let other = setup();
        for (batch, signer, at) in [("b1", ANA, 10), ("b2", LUIS, own_clock)] {
            assert!(signed(&other, batch, signer, &[month(at)]).await.refused.is_empty());
        }
        for test in [&luis, &other] {
            assert_eq!(attribution_of(test, "folders", "folder_month").0, Some(ANA));
            let theirs = purge(SyncEntity::Folder, "folder_month", 70);
            let result = signed(test, "b3", LUIS, std::slice::from_ref(&theirs)).await;
            assert_eq!(result.refused, refused(&theirs, OpRefusal::CreatorRequired));
            let by_ana = purge(SyncEntity::Folder, "folder_month", 71);
            assert!(signed(test, "b4", ANA, &[by_ana]).await.refused.is_empty());
            assert_eq!(purged_count(test, "folder_month"), 1);
        }
    }
}

#[tokio::test]
async fn an_own_creation_met_first_keeps_its_author() {
    let test = setup();
    own_month(&test, 5);
    let applier = applier(&test, SPACE);
    applier.record_own_creations(&[month(5)], LUIS).await.unwrap();
    assert!(signed(&test, "b1", ANA, &[month(10)]).await.refused.is_empty());
    assert_eq!(attribution_of(&test, "folders", "folder_month").0, Some(LUIS));

    // A snapshot names nobody for a row its owner had not sent: the creation that follows it does.
    let unnamed = AttributionRow {
        entity: SyncEntity::Folder,
        entity_id: "folder_month".into(),
        added_by: None,
        deleted_by: None,
    };
    applier.apply_attribution(&[unnamed]).await.unwrap();
    assert!(signed(&test, "b2", OWNER, &[month(5)]).await.refused.is_empty());
    assert_eq!(attribution_of(&test, "folders", "folder_month").0, Some(OWNER));

    // A clock this device does not trust names nobody either: its fields were not taken.
    let test = setup();
    own_month(&test, 5);
    let ahead = month(10_000_000_000_000);
    signed(&test, "b1", ANA, &[ahead]).await;
    assert_eq!(attribution_of(&test, "folders", "folder_month").0, None);
}

// Parents ----------------------------------------------------------------------------------------------------

fn parent_of(test: &TestDb, table: &str, column: &str, id: &str) -> Option<String> {
    test.conn(|conn| {
        conn.query_row(&format!("SELECT {column} FROM {table} WHERE id = ?"), [id], |row| {
            row.get(0)
        })
        .unwrap()
    })
}

#[tokio::test]
async fn an_item_never_enters_a_folder_of_another_space() {
    let test = setup();
    let now = now_text();
    test.exec(&format!(
        "INSERT INTO folders (id, name, created_at, updated_at, space_id) \
         VALUES ('folder_mine', 'Privada', '{now}', '{now}', '{PERSONAL_SPACE_ID}')"
    ));
    let asset_in = |id: &str, folder: &str, at: i64| {
        let mut fields = asset_fields();
        fields["folder_id"] = json!(folder);
        op(SyncEntity::Asset, id, at, fields)
    };
    let folder_in = |id: &str, parent: Value, at: i64| {
        let fields = json!({"name": "Docs", "parent_id": parent, "created_at": iso(), "deleted_at": null});
        op(SyncEntity::Folder, id, at, fields)
    };
    let ops = [
        asset_in("asset_a", "folder_mine", 10),
        folder_in("folder_a", json!("folder_mine"), 11),
        // Not here yet: it keeps the id and shows up in the folder when that arrives.
        asset_in("asset_b", "folder_later", 12),
        // Ids that the personal space will use later.
        asset_in("asset_c", "folder_foreseen", 13),
        folder_in("folder_c", json!("folder_foreseen"), 14),
    ];
    assert!(signed(&test, "b1", ANA, &ops).await.refused.is_empty());
    assert_eq!(parent_of(&test, "assets", "folder_id", "asset_a"), None);
    assert_eq!(parent_of(&test, "folders", "parent_id", "folder_a"), None);

    let later = [folder_in("folder_later", Value::Null, 20)];
    assert!(signed(&test, "b2", LUIS, &later).await.refused.is_empty());
    assert_eq!(
        parent_of(&test, "assets", "folder_id", "asset_b").as_deref(),
        Some("folder_later")
    );

    let foreseen = [folder_in("folder_foreseen", Value::Null, 30)];
    SyncApplyPort::apply_batch(&applier(&test, PERSONAL_SPACE_ID), "p1", 1, &foreseen)
        .await
        .unwrap();
    assert_eq!(parent_of(&test, "assets", "folder_id", "asset_c"), None);
    assert_eq!(parent_of(&test, "folders", "parent_id", "folder_c"), None);
}

#[tokio::test]
async fn a_file_of_a_purged_folder_goes_to_the_root() {
    let test = setup();
    assert!(signed(&test, "b1", ANA, &[month(10)]).await.refused.is_empty());
    let gone = purge(SyncEntity::Folder, "folder_month", 11);
    assert!(signed(&test, "b2", ANA, &[gone]).await.refused.is_empty());

    // Luis's device made the folder again; its id stays purged here.
    let mut photo = asset_fields();
    photo["folder_id"] = json!("folder_month");
    let ops = [month(20), op(SyncEntity::Asset, "asset_l", 21, photo.clone())];
    assert!(signed(&test, "b3", LUIS, &ops).await.refused.is_empty());
    assert_eq!(test.count("SELECT count(*) FROM folders WHERE id = 'folder_month'"), 0);
    assert_eq!(parent_of(&test, "assets", "folder_id", "asset_l"), None);

    // A device that made it again itself has where to put the file.
    own_month(&test, 30);
    let ops = [op(SyncEntity::Asset, "asset_m", 31, photo)];
    assert!(signed(&test, "b4", LUIS, &ops).await.refused.is_empty());
    assert_eq!(
        parent_of(&test, "assets", "folder_id", "asset_m").as_deref(),
        Some("folder_month")
    );
}

// What a peer's values may do ----------------------------------------------------------------------------------

struct At(DateTime<Utc>);

impl ClockPort for At {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

fn day(days: i64) -> DateTime<Utc> {
    *NOW + TimeDelta::days(days)
}

fn applier_on(test: &TestDb, days: i64) -> SQLiteSyncApplier {
    let now = day(days);
    SQLiteSyncApplier::with_clock(
        test.db.clone(),
        SPACE,
        None,
        None,
        fixed_ms(1_000 + days),
        Arc::new(move || now),
    )
}

/// A batch signed by Ana that this device applies on day `days`.
async fn on_day(test: &TestDb, days: i64, batch: &str, operations: &[SyncOperation]) -> SignedApply {
    SyncApplierPort::apply_signed_batch(&applier_on(test, days), batch, 1, operations, ANA, &registry())
        .await
        .unwrap()
}

fn trashed(entity: SyncEntity, id: &str, at: i64, claimed: DateTime<Utc>) -> SyncOperation {
    op(entity, id, at, json!({"deleted_at": format_datetime(&claimed)}))
}

fn trash_on(test: &TestDb, days: i64) -> SQLiteTrashRepository {
    SQLiteTrashRepository::new(test.db.clone(), Arc::new(At(day(days))), Some(30))
}

async fn expired_on(test: &TestDb, days: i64) -> Vec<String> {
    let items = trash_on(test, days).expired(day(days), 100).await.unwrap();
    let mut ids: Vec<String> = items.into_iter().map(|item| item.id).collect();
    ids.sort();
    ids
}

/// What the trash shows, which is what the purge does: `(deleted_at, purge_at)`.
async fn shown(test: &TestDb, id: &str) -> (DateTime<Utc>, DateTime<Utc>) {
    let scope = SpaceScope::one(SPACE);
    let (items, _) = trash_on(test, 0).list(None, 50, &scope).await.unwrap();
    let item = items.into_iter().find(|item| item.id == id).unwrap();
    (item.deleted_at, item.purge_at)
}

#[tokio::test]
async fn the_date_a_member_claims_does_not_shorten_the_trash() {
    let test = setup();
    let ops: Vec<SyncOperation> = ["asset_old", "asset_ahead", "asset_kept"]
        .iter()
        .map(|id| op(SyncEntity::Asset, id, 10, asset_fields()))
        .collect();
    on_day(&test, 0, "b1", &ops).await;
    let ops = [
        trashed(SyncEntity::Asset, "asset_old", 20, day(-60)),
        trashed(SyncEntity::Asset, "asset_ahead", 20, day(4_000)),
    ];
    on_day(&test, 0, "b2", &ops).await;

    assert_eq!(shown(&test, "asset_old").await, (day(-60), day(30)));
    assert_eq!(
        shown(&test, "asset_ahead").await,
        (day(0), day(30)),
        "a date ahead counts from now too"
    );
    assert!(expired_on(&test, 29).await.is_empty());

    // Sent again with an older date it keeps its days; in and out of the trash it gets new ones.
    on_day(&test, 5, "b3", &[trashed(SyncEntity::Asset, "asset_old", 30, day(-90))]).await;
    assert_eq!(shown(&test, "asset_old").await.1, day(30));
    let restored = op(SyncEntity::Asset, "asset_ahead", 30, json!({"deleted_at": null}));
    on_day(&test, 5, "b4", &[restored]).await;
    assert_eq!(test.count("SELECT count(*) FROM trash_seen"), 1);
    on_day(
        &test,
        6,
        "b5",
        &[trashed(SyncEntity::Asset, "asset_ahead", 40, day(-60))],
    )
    .await;
    assert_eq!(expired_on(&test, 30).await, ["asset_old"]);
    assert_eq!(expired_on(&test, 36).await, ["asset_ahead", "asset_old"]);
}

#[tokio::test]
async fn what_arrives_in_the_trash_counts_from_its_arrival() {
    let test = setup();
    let mut born = asset_fields();
    born["deleted_at"] = json!(format_datetime(&day(-60)));
    on_day(&test, 0, "b1", &[op(SyncEntity::Asset, "asset_born", 10, born.clone())]).await;
    // The same in a snapshot, where nobody signs each value.
    let clocks = born
        .as_object()
        .unwrap()
        .keys()
        .map(|field| (field.clone(), hlc(10)))
        .collect();
    let state = EntityState {
        entity: SyncEntity::Asset,
        entity_id: "asset_snap".into(),
        fields: born.as_object().cloned().unwrap(),
        clocks,
    };
    SyncApplyPort::apply_snapshot(&applier(&test, SPACE), stream::iter([Ok(state)]).boxed(), &[], None)
        .await
        .unwrap();
    assert!(expired_on(&test, 29).await.is_empty());
    assert_eq!(expired_on(&test, 30).await, ["asset_born", "asset_snap"]);

    // The personal space goes by the date alone, as it always did.
    let ops = [op(SyncEntity::Asset, "asset_mine", 10, born)];
    SyncApplyPort::apply_batch(&applier(&test, PERSONAL_SPACE_ID), "p1", 1, &ops)
        .await
        .unwrap();
    assert_eq!(expired_on(&test, 0).await, ["asset_mine"]);
    assert_eq!(
        test.count("SELECT count(*) FROM trash_seen WHERE entity_id = 'asset_mine'"),
        0
    );
}

#[tokio::test]
async fn a_folder_waits_for_what_was_put_in_it() {
    let test = setup();
    let mut inside = asset_fields();
    inside["folder_id"] = json!("folder_f");
    let folder = op(
        SyncEntity::Folder,
        "folder_f",
        10,
        json!({"name": "F", "created_at": iso(), "deleted_at": null}),
    );
    let ops = [
        folder,
        op(SyncEntity::Asset, "asset_in", 11, inside),
        op(SyncEntity::Asset, "asset_out", 11, asset_fields()),
    ];
    on_day(&test, 0, "b1", &ops).await;
    on_day(&test, 0, "b2", &[trashed(SyncEntity::Folder, "folder_f", 20, day(-60))]).await;
    assert!(
        expired_on(&test, 29).await.is_empty(),
        "the contents go with it, not before"
    );
    // Moved into a folder that is about to go.
    let moved = op(SyncEntity::Asset, "asset_out", 30, json!({"folder_id": "folder_f"}));
    on_day(&test, 28, "b3", &[moved]).await;
    assert_eq!(shown(&test, "folder_f").await.1, day(58));
    assert!(expired_on(&test, 57).await.is_empty());
    assert_eq!(expired_on(&test, 58).await, ["folder_f"]);

    let trash = trash_on(&test, 58);
    assert_eq!(trash.purge(&["folder_f".to_string()]).await.unwrap(), 1);
    assert_eq!(test.count("SELECT count(*) FROM trash_seen"), 0);
    assert_eq!(test.count("SELECT count(*) FROM assets"), 0);
}

#[tokio::test]
async fn blob_parts_outside_the_files_channel_are_dropped() {
    let test = setup();
    test.exec(&format!(
        "UPDATE spaces SET files_channel_id = -1000000000077 WHERE id = '{SPACE}'"
    ));
    let parts = |channel: Value, message: i64| json!([{"index": 0, "channel_id": channel, "message_id": message, "size_bytes": 10}]);
    let blob = |id: &str, at: i64, parts: Value| {
        let mut fields = blob_fields("asset_a");
        fields["parts"] = parts;
        op(SyncEntity::Blob, id, at, fields)
    };
    let ops = [
        op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
        blob("blob_marked", 11, parts(json!(-1_000_000_000_077_i64), 5)),
        blob("blob_bare", 11, parts(json!(77), 6)),
        blob("blob_person", 11, parts(json!(777_000), 7)),
        blob("blob_other", 11, parts(json!(-1_000_000_000_078_i64), 8)),
    ];
    signed(&test, "b1", ANA, &ops).await;
    let mut kept = test.strings("SELECT blob_ref_id FROM blob_parts");
    kept.sort();
    assert_eq!(kept, ["blob_bare", "blob_marked"]);

    // Nor can a later op move the parts of a blob elsewhere; the good ones stay.
    let away = op(
        SyncEntity::Blob,
        "blob_marked",
        20,
        json!({"parts": parts(json!(777_000), 1)}),
    );
    signed(&test, "b2", ANA, &[away]).await;
    assert_eq!(
        test.strings("SELECT message_id FROM blob_parts WHERE blob_ref_id = 'blob_marked'"),
        ["5"]
    );
}

#[tokio::test]
async fn ids_that_could_name_another_path_are_refused() {
    let test = setup();
    let bad = [
        "../../x", "/etc", "a/b", "..", ".hidden", "a\\b", "C:x", "playback", "a b",
    ];
    let mut ops: Vec<SyncOperation> = bad
        .iter()
        .map(|id| op(SyncEntity::Asset, id, 10, asset_fields()))
        .collect();
    ops.push(op(SyncEntity::Asset, "asset_a", 10, asset_fields()));
    signed(&test, "b1", ANA, &ops).await;
    assert_eq!(
        test.strings("SELECT id FROM assets"),
        ["asset_a"],
        "the rest of the batch still counts"
    );
}

#[tokio::test]
async fn a_value_that_makes_no_sense_leaves_the_field_as_it_was() {
    let test = setup();
    signed(
        &test,
        "b1",
        ANA,
        &[op(SyncEntity::Asset, "asset_a", 10, asset_fields())],
    )
    .await;
    let odd = json!({"mode": "x", "size_bytes": -5, "filename": "b.jpg", "kind": "hologram"});
    signed(&test, "b2", ANA, &[op(SyncEntity::Asset, "asset_a", 20, odd)]).await;
    let row = "SELECT mode || ' ' || size_bytes || ' ' || filename || ' ' || kind FROM assets";
    // A kind some newer version may know is kept as it came; the good field of the op counts.
    assert_eq!(test.strings(row), ["photos 10 b.jpg hologram"]);
    // The dropped fields left no clock behind: an older valid op still wins on every device.
    let older = op(
        SyncEntity::Asset,
        "asset_a",
        15,
        json!({"mode": "drive", "size_bytes": 12}),
    );
    signed(&test, "b3", ANA, &[older]).await;
    assert_eq!(test.strings(row), ["drive 12 b.jpg hologram"]);
    let listed = SQLiteAssetRepository::new(test.db.clone());
    let asset = listed.get("asset_a").await.unwrap().unwrap();
    assert_eq!(asset.kind, AssetKind::Other);
}

#[tokio::test]
async fn one_odd_row_does_not_stop_the_timeline_or_a_purge() {
    let test = setup();
    let mut later = blob_fields("asset_a");
    later["encryption_mode"] = json!("later_v9");
    let ops = [
        op(SyncEntity::Asset, "asset_a", 10, asset_fields()),
        op(SyncEntity::Asset, "asset_b", 10, asset_fields()),
        op(SyncEntity::Blob, "blob_a", 11, later),
    ];
    on_day(&test, 0, "b1", &ops).await;
    // As a version without these checks left it.
    test.exec("UPDATE assets SET taken_local = 'some day', placement = 'elsewhere' WHERE id = 'asset_a'");

    let assets = SQLiteAssetRepository::new(test.db.clone());
    let filter = TimelineFilterSpec {
        scope: SpaceScope::one(SPACE),
        ..TimelineFilterSpec::default()
    };
    let (groups, _) = assets.list_photos_timeline(&filter, None, 50).await.unwrap();
    let mut shown: Vec<String> = groups.into_iter().flat_map(|group| group.asset_ids).collect();
    shown.sort();
    assert_eq!(shown, ["asset_a", "asset_b"]);

    // An edit made here leaves what this version cannot read as it was.
    let mut asset = assets.get("asset_a").await.unwrap().unwrap();
    asset.favorite = true;
    assets.save(&asset).await.unwrap();
    assert_eq!(
        test.strings("SELECT placement || ' ' || favorite FROM assets WHERE id = 'asset_a'"),
        ["elsewhere 1"]
    );

    on_day(&test, 0, "b2", &[trashed(SyncEntity::Asset, "asset_a", 20, day(0))]).await;
    let trash = trash_on(&test, 30);
    assert_eq!(expired_on(&test, 30).await, ["asset_a"]);
    let scope = trash.expand(&["asset_a".to_string()]).await.unwrap();
    assert!(trash.purge_blobs(&scope.asset_ids).await.unwrap().is_empty());
    assert_eq!(trash.purge(&["asset_a".to_string()]).await.unwrap(), 1);
    assert_eq!(test.count("SELECT count(*) FROM blob_refs"), 0);
}

// Dated folders that come back -------------------------------------------------------------------------------

fn dated_folder() -> String {
    photo_folder_ids(SPACE, NaiveDate::from_ymd_opt(2026, 11, 3).unwrap()).2
}

fn dated(at: i64) -> SyncOperation {
    SyncOperation {
        entity_id: dated_folder(),
        ..month(at)
    }
}

fn photo_in(folder_id: &str, asset_id: &str, at: i64) -> SyncOperation {
    let mut fields = asset_fields();
    fields["folder_id"] = json!(folder_id);
    op(SyncEntity::Asset, asset_id, at, fields)
}

/// The same row and clocks as `operation` gives, made on this device.
fn made_here(test: &TestDb, operation: &SyncOperation) {
    let (id, now) = (&operation.entity_id, now_text());
    test.exec(&format!(
        "INSERT INTO folders (id, name, created_at, updated_at, space_id) \
         VALUES ('{id}', '2026-11 noviembre', '{now}', '{now}', '{SPACE}')"
    ));
    for field in operation.fields.keys() {
        test.exec(&format!(
            "INSERT INTO sync_field_clocks (space_id, entity, entity_id, field, hlc) \
             VALUES ('{SPACE}', 'folder', '{id}', '{field}', '{}')",
            operation.hlc
        ));
    }
}

fn has_folder(test: &TestDb, id: &str) -> bool {
    test.count(&format!("SELECT count(*) FROM folders WHERE id = '{id}'")) == 1
}

/// Each `(signer, op)` in a batch of its own, in this order.
async fn channel(test: &TestDb, batches: &[(i64, SyncOperation)]) {
    for (signer, operation) in batches {
        let result = signed(test, &operation.op_id, *signer, std::slice::from_ref(operation)).await;
        assert!(result.refused.is_empty(), "{}", operation.op_id);
    }
}

/// Ana's month was purged at 20 and Luis's came at 30: what every device must show.
fn assert_came_back(test: &TestDb, how: &str) {
    let folder = dated_folder();
    assert!(has_folder(test, &folder), "{how}");
    assert_eq!(attribution_of(test, "folders", &folder).0, Some(LUIS), "{how}");
    let parent = |asset: &str| parent_of(test, "assets", "folder_id", asset);
    assert_eq!(parent("asset_old"), None, "{how}: went to the root with the purge");
    assert_eq!(parent("asset_new"), Some(folder), "{how}");
}

#[tokio::test]
async fn a_dated_folder_created_after_its_purge_comes_back_on_every_device() {
    let folder = dated_folder();
    let old = [(ANA, dated(10)), (ANA, photo_in(&folder, "asset_old", 11))];
    let gone = (ANA, purge(SyncEntity::Folder, &folder, 20));
    let new = [(LUIS, dated(30)), (LUIS, photo_in(&folder, "asset_new", 31))];

    let third = setup();
    channel(&third, &old).await;
    channel(&third, std::slice::from_ref(&gone)).await;
    assert!(!has_folder(&third, &folder));
    channel(&third, &new).await;
    assert_came_back(&third, "in order");

    // Luis made it before he read anything of Ana's.
    let luis = setup();
    made_here(&luis, &dated(30));
    channel(&luis, &old).await;
    channel(&luis, std::slice::from_ref(&gone)).await;
    applier(&luis, SPACE)
        .record_own_creations(&[dated(30)], LUIS)
        .await
        .unwrap();
    channel(&luis, &new[1..]).await;
    assert_came_back(&luis, "made here first");

    let late = setup();
    channel(&late, &[purge_by_owner(&folder, 20)]).await;
    channel(&late, &new).await;
    channel(&late, &old).await;
    assert_came_back(&late, "what is older comes last");

    // Everything again, as after going back in the channel, changes nothing.
    for test in [&third, &luis, &late] {
        for (index, (signer, operation)) in old.iter().chain(&new).enumerate() {
            signed(
                test,
                &format!("again-{index}"),
                *signer,
                std::slice::from_ref(operation),
            )
            .await;
        }
        assert_came_back(test, "again");
    }
}

#[tokio::test]
async fn snapshots_bring_a_dated_folder_back_whatever_this_device_knew() {
    let folder = dated_folder();
    let source = setup();
    channel(
        &source,
        &[
            (ANA, dated(10)),
            (ANA, photo_in(&folder, "asset_old", 11)),
            (ANA, purge(SyncEntity::Folder, &folder, 20)),
            (LUIS, dated(30)),
            (LUIS, photo_in(&folder, "asset_new", 31)),
        ],
    )
    .await;
    let snapshots = SQLiteSnapshotSource::new(source.db.clone(), index(&source), SPACE);
    let mut states: Vec<EntityState> = snapshots.iter_states().map(|state| state.unwrap()).collect().await;
    assert!(
        states.iter().any(|state| state.entity_id == folder),
        "the folder is in it"
    );
    // Only assets with an uploaded original travel: these two are written as they are there.
    let state_of = |operation: SyncOperation| EntityState {
        entity: operation.entity,
        entity_id: operation.entity_id,
        clocks: operation
            .fields
            .keys()
            .map(|field| (field.clone(), operation.hlc.clone()))
            .collect(),
        fields: operation.fields,
    };
    states.push(state_of(op(SyncEntity::Asset, "asset_old", 11, asset_fields())));
    states.push(state_of(photo_in(&folder, "asset_new", 31)));
    let purged = snapshots.purged().await.unwrap();
    let attribution = snapshots.attribution().await.unwrap();

    let fresh = setup();
    let before_the_purge = setup();
    channel(
        &before_the_purge,
        &[(ANA, dated(10)), (ANA, photo_in(&folder, "asset_old", 11))],
    )
    .await;
    let after_it = setup();
    channel(&after_it, &[purge_by_owner(&folder, 20)]).await;
    for (test, how) in [
        (&fresh, "nothing"),
        (&before_the_purge, "the first folder"),
        (&after_it, "the purge"),
        (&source, "everything"),
    ] {
        let applier = applier(test, SPACE);
        let stream = stream::iter(states.clone().into_iter().map(Ok)).boxed();
        applier.apply_snapshot(stream, &purged, None).await.unwrap();
        applier.apply_attribution(&attribution).await.unwrap();
        assert_came_back(test, how);
    }

    // A snapshot from before the folder came back does not take it away.
    let old = [("folder".to_string(), folder.clone(), hlc(20))];
    let applier = applier(&source, SPACE);
    applier
        .apply_snapshot(stream::iter(Vec::new()).boxed(), &old, None)
        .await
        .unwrap();
    assert_came_back(&source, "an older snapshot");
}

#[tokio::test]
async fn only_a_creation_newer_than_every_purge_brings_a_dated_folder_back() {
    let folder = dated_folder();
    let test = setup();
    let edit = |at: i64| op(SyncEntity::Folder, &folder, at, json!({"name": "Noviembre"}));
    channel(&test, &[(ANA, dated(10)), purge_by_owner(&folder, 20)]).await;
    channel(&test, &[(ANA, dated(15)), (ANA, edit(40))]).await;
    let mut unreadable = dated(41);
    unreadable.fields.insert("created_at".into(), json!(null));
    channel(&test, &[(ANA, unreadable)]).await;
    assert!(
        !has_folder(&test, &folder),
        "older, not a creation, or not a readable one"
    );

    // Purged again while it was gone: the last purge counts.
    channel(&test, &[purge_by_owner(&folder, 50), (LUIS, dated(45))]).await;
    assert!(!has_folder(&test, &folder));
    channel(&test, &[(LUIS, dated(60))]).await;
    assert!(has_folder(&test, &folder));

    // Who made it since depends on what each device read first: from now on only the owner purges it.
    let by_luis = purge(SyncEntity::Folder, &folder, 69);
    let result = signed(&test, "by-luis", LUIS, std::slice::from_ref(&by_luis)).await;
    assert_eq!(result.refused, refused(&by_luis, OpRefusal::CreatorRequired));
    channel(&test, &[purge_by_owner(&folder, 70), (ANA, dated(65))]).await;
    assert!(!has_folder(&test, &folder));
    assert_eq!(
        one(
            &test,
            &format!("SELECT hlc FROM sync_purged WHERE entity_id = '{folder}'")
        ),
        Some(hlc(70))
    );
}

/// Purged at 20, something put in it at 25 by who did not know, and created again at 30.
fn put_in_between(folder: &str) -> [(i64, SyncOperation); 4] {
    let trip = json!({"name": "Viaje", "parent_id": folder, "created_at": iso(), "deleted_at": null});
    [
        purge_by_owner(folder, 20),
        (ANA, photo_in(folder, "asset_between", 25)),
        (ANA, op(SyncEntity::Folder, "folder_trip", 26, trip)),
        (LUIS, dated(30)),
    ]
}

fn between(test: &TestDb) -> [Option<String>; 2] {
    [
        parent_of(test, "assets", "folder_id", "asset_between"),
        parent_of(test, "folders", "parent_id", "folder_trip"),
    ]
}

#[tokio::test]
async fn what_was_put_in_between_the_purge_and_the_new_folder_ends_in_it_in_any_order() {
    let folder = dated_folder();
    let inside = [Some(folder.clone()), Some(folder.clone())];
    let ops = put_in_between(&folder);
    let mut orders = Vec::new();
    for a in 0..4 {
        for b in 0..4 {
            for c in 0..4 {
                let order = BTreeSet::from([a, b, c]);
                if order.len() == 3 {
                    orders.push([a, b, c, 6 - a - b - c]);
                }
            }
        }
    }
    assert_eq!(orders.len(), 24);
    for order in orders {
        for knew_the_first in [false, true] {
            let test = setup();
            if knew_the_first {
                channel(&test, &[(ANA, dated(10))]).await;
            }
            for index in order {
                channel(&test, std::slice::from_ref(&ops[index])).await;
            }
            assert_eq!(between(&test), inside, "{order:?}, {knew_the_first}");
        }
    }
}

/// A device that put them in the first folder before it heard of the purge.
async fn offline() -> TestDb {
    let folder = dated_folder();
    let [gone, photo, trip, _] = put_in_between(&folder);
    let test = setup();
    channel(&test, &[(ANA, dated(10)), photo, trip]).await;
    channel(&test, &[gone]).await;
    assert!(!has_folder(&test, &folder));
    assert_eq!(between(&test), [None, None], "at the root, where they can be seen");
    test
}

#[tokio::test]
async fn what_this_device_put_in_a_folder_purged_meanwhile_comes_back_with_it() {
    let folder = dated_folder();
    let [_, _, _, new] = put_in_between(&folder);
    let inside = [Some(folder.clone()), Some(folder.clone())];
    let test = offline().await;
    channel(&test, std::slice::from_ref(&new)).await;
    assert_eq!(between(&test), inside);

    // Or this device makes the folder again, and meets its own batch later.
    let test = offline().await;
    made_here(&test, &new.1);
    applier(&test, SPACE)
        .record_own_creations(std::slice::from_ref(&new.1), LUIS)
        .await
        .unwrap();
    assert_eq!(between(&test), inside);

    // Not what somebody moved since, nor what a later purge covers.
    let test = offline().await;
    let moved = op(SyncEntity::Asset, "asset_between", 27, json!({"folder_id": null}));
    channel(&test, &[(ANA, moved), new.clone()]).await;
    assert_eq!(between(&test), [None, Some(folder.clone())]);
    let test = offline().await;
    channel(&test, &[purge_by_owner(&folder, 28), new.clone()]).await;
    assert_eq!(between(&test), [None, None]);
}

#[tokio::test]
async fn a_snapshot_says_where_what_waits_at_the_root_belongs() {
    let folder = dated_folder();
    let [gone, photo, trip, new] = put_in_between(&folder);
    let source = setup();
    // Only assets with an uploaded original travel.
    let blob = op(SyncEntity::Blob, "blob_between", 27, blob_fields("asset_between"));
    channel(&source, &[gone, photo, trip, (ANA, blob)]).await;
    let snapshots = SQLiteSnapshotSource::new(source.db.clone(), index(&source), SPACE);
    let states: Vec<EntityState> = snapshots.iter_states().map(|state| state.unwrap()).collect().await;
    for (id, field) in [("asset_between", "folder_id"), ("folder_trip", "parent_id")] {
        let state = states.iter().find(|state| state.entity_id == id).unwrap();
        assert_eq!(state.fields[field], json!(folder), "{id}");
    }
    let purged = snapshots.purged().await.unwrap();

    let fresh = setup();
    applier(&fresh, SPACE)
        .apply_snapshot(stream::iter(states.into_iter().map(Ok)).boxed(), &purged, None)
        .await
        .unwrap();
    assert_eq!(between(&fresh), [None, None]);
    for test in [&fresh, &source] {
        channel(test, std::slice::from_ref(&new)).await;
        assert_eq!(between(test), [Some(folder.clone()), Some(folder.clone())]);
    }
}

#[tokio::test]
async fn a_dated_folder_that_comes_back_starts_its_days_in_the_trash_again() {
    let test = setup();
    let folder = dated_folder();
    let stamps = "SELECT count(*) FROM trash_seen";
    let first = [dated(10), trashed(SyncEntity::Folder, &folder, 11, day(0))];
    on_day(&test, 0, "b1", &first).await;
    assert_eq!(shown(&test, &folder).await.1, day(30));
    on_day(&test, 10, "b2", &[purge(SyncEntity::Folder, &folder, 20)]).await;
    assert_eq!(test.count(stamps), 0);

    on_day(&test, 20, "b3", &[dated(30)]).await;
    assert!(has_folder(&test, &folder));
    assert_eq!(test.count(stamps), 0, "it is not in the trash");
    let again = trashed(SyncEntity::Folder, &folder, 40, day(0));
    on_day(&test, 21, "b4", &[again]).await;
    assert_eq!(shown(&test, &folder).await.1, day(51), "nothing left of the first time");
    assert!(expired_on(&test, 50).await.is_empty());

    // Only the organizer purges it now; the one Ana may not do changes nothing.
    let refused = on_day(&test, 22, "b5", &[purge(SyncEntity::Folder, &folder, 50)]).await;
    assert_eq!(refused.refused.len(), 1);
    assert_eq!(expired_on(&test, 51).await, [folder.clone()]);
    channel(&test, &[purge_by_owner(&folder, 60)]).await;
    assert!(!has_folder(&test, &folder));
    assert_eq!(test.count(stamps), 0);
}

#[tokio::test]
async fn what_is_put_back_in_a_folder_in_the_trash_gets_all_its_days() {
    let test = setup();
    let folder = dated_folder();
    let ops = [photo_in(&folder, "asset_between", 25)];
    channel(&test, &[purge_by_owner(&folder, 20)]).await;
    on_day(&test, 0, "b1", &ops).await;
    // Made and trashed here before this device met its own batch.
    made_here(&test, &dated(30));
    test.exec(&format!(
        "UPDATE folders SET deleted_at = '{}' WHERE id = '{folder}'",
        now_text()
    ));
    assert_eq!(shown(&test, &folder).await.1, day(30));
    applier_on(&test, 28)
        .record_own_creations(&[dated(30)], LUIS)
        .await
        .unwrap();
    let parent = || parent_of(&test, "assets", "folder_id", "asset_between");
    assert_eq!(parent(), Some(folder.clone()));
    assert_eq!(shown(&test, &folder).await.1, day(58));
    assert!(expired_on(&test, 57).await.is_empty());

    // At the root again with the next purge, it is in no trash.
    channel(&test, &[purge_by_owner(&folder, 50)]).await;
    assert_eq!(parent(), None);
    assert_eq!(test.count("SELECT count(*) FROM trash_seen"), 0);
}

#[tokio::test]
async fn a_dated_folder_of_the_personal_space_stays_purged() {
    let test = setup();
    let folder = photo_folder_ids(PERSONAL_SPACE_ID, NaiveDate::from_ymd_opt(2026, 11, 3).unwrap()).2;
    let created = |at: i64| SyncOperation {
        entity_id: folder.clone(),
        ..month(at)
    };
    let ops = [created(10), purge(SyncEntity::Folder, &folder, 20), created(30)];
    SyncApplyPort::apply_batch(&applier(&test, PERSONAL_SPACE_ID), "p1", 1, &ops)
        .await
        .unwrap();
    assert!(!has_folder(&test, &folder));
}

fn purge_by_owner(folder_id: &str, at: i64) -> (i64, SyncOperation) {
    (OWNER, purge(SyncEntity::Folder, folder_id, at))
}
