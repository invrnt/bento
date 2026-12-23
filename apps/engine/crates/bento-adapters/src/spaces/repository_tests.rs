//! Tests of `SQLiteSpaceRepository` over a temporary catalog.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, TimeZone, Utc};

use bento_domain::space_membership::OwnerKeys;
use bento_domain::space_rules::{KeysEffect, Readmission, Rekey};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind, SpaceRole, SpaceRow, SpaceState};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{EPOCH_FLOOR, SPACE_KEYS_MISSING};
use bento_ports::spaces::{SpaceRegistryPort, SpaceRepositoryPort};

use super::SQLiteSpaceRepository;
use crate::sync::mapping::to_db_datetime;
use crate::sync::records::get_state;
use crate::sync::test_support::{NOW, TestDb, fixed_now};

const SPACE: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
const OWNER: i64 = 100;
const ALICE: i64 = 200;
const BOB: i64 = 300;

fn at(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 10, 0, 0).unwrap() + Duration::minutes(minutes)
}

fn shared_row(owner_user_id: Option<i64>) -> SpaceRow {
    SpaceRow {
        space_id: SPACE.into(),
        kind: SpaceKind::Shared,
        name: Some("Family".into()),
        color: Some("teal".into()),
        role: SpaceRole::Member,
        owner_user_id,
        files_channel_id: Some(11),
        sync_channel_id: Some(12),
        state: SpaceState::Active,
        created_at: at(0),
        joined_at: Some(at(1)),
        ended_at: None,
        notify: true,
    }
}

fn setup() -> (TestDb, SQLiteSpaceRepository) {
    let db = TestDb::new();
    let repo = SQLiteSpaceRepository::with_now(db.db.clone(), fixed_now());
    (db, repo)
}

async fn with_space(owner_user_id: Option<i64>) -> (TestDb, SQLiteSpaceRepository) {
    let (db, repo) = setup();
    repo.upsert(&shared_row(owner_user_id)).await.unwrap();
    (db, repo)
}

fn insert_member(db: &TestDb, user_id: i64, role: &str, key: u8, added: i64) {
    db.exec(&format!(
        "INSERT INTO space_members (space_id, user_id, name, username, role, sign_pub, box_pub, key_version, added_at) \
         VALUES ('{SPACE}', {user_id}, 'User {user_id}', NULL, '{role}', '{}', '{}', 1, '{}')",
        b64url_encode(&[key; 32]),
        b64url_encode(&[key + 1; 32]),
        to_db_datetime(&at(added)),
    ));
}

fn owner_keys(entries: &[(i64, u8)]) -> OwnerKeys {
    let keys: BTreeMap<i64, Vec<u8>> = entries
        .iter()
        .map(|(version, key)| (*version, vec![*key; 32]))
        .collect();
    OwnerKeys {
        user_id: OWNER,
        key_version: *keys.keys().max().unwrap(),
        keys,
    }
}

#[tokio::test]
async fn spaces_upsert_keeps_notify_and_lists_personal_first() {
    let (db, repo) = setup();
    let mut row = shared_row(None);
    row.notify = false;
    repo.upsert(&row).await.unwrap();
    row.notify = true;
    row.name = Some("Renamed".into());
    repo.upsert(&row).await.unwrap();
    let stored = repo.get(SPACE).await.unwrap().unwrap();
    assert!(!stored.notify);
    assert_eq!(stored.name.as_deref(), Some("Renamed"));
    assert_eq!(stored.kind, SpaceKind::Shared);
    assert_eq!(stored.joined_at, Some(at(1)));
    assert_eq!(
        db.strings(&format!("SELECT updated_at FROM spaces WHERE id = '{SPACE}'")),
        vec![to_db_datetime(&NOW)]
    );
    let listed = repo.list().await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].space_id, PERSONAL_SPACE_ID);
    assert_eq!(listed[1].space_id, SPACE);
    assert!(repo.get("spc_missing").await.unwrap().is_none());

    repo.set_state(SPACE, SpaceState::Left, Some(at(5))).await.unwrap();
    let ended = repo.get(SPACE).await.unwrap().unwrap();
    assert_eq!(ended.state, SpaceState::Left);
    assert_eq!(ended.ended_at, Some(at(5)));
    let missing = repo.set_state("spc_missing", SpaceState::Left, None).await.unwrap_err();
    assert_eq!(missing.code, "space_not_found");
}

#[tokio::test]
async fn registry_round_trips_members_owner_and_anchor() {
    let (db, repo) = with_space(Some(OWNER)).await;
    insert_member(&db, OWNER, "owner", 1, 0);
    insert_member(&db, ALICE, "member", 3, 1);
    repo.anchor_owner_keys(SPACE, &owner_keys(&[(1, 1)])).await.unwrap();

    let registry = repo.registry(SPACE).await.unwrap();
    assert_eq!(registry.space_id, SPACE);
    assert_eq!(registry.owner_user_id, OWNER);
    assert_eq!(registry.members.len(), 2);
    let alice = registry.member(ALICE).unwrap();
    assert_eq!(alice.sign_pub, vec![3; 32]);
    assert_eq!(alice.box_pub, vec![4; 32]);
    assert_eq!(alice.role, SpaceRole::Member);
    assert!(alice.is_active());
    assert_eq!(registry.owner_keys, BTreeMap::from([(1, vec![1; 32])]));

    let record = repo.member(SPACE, ALICE).await.unwrap().unwrap();
    assert_eq!(record.name, "User 200");
    assert_eq!(record.added_at, at(1));
    assert_eq!(record.key_version, 1);
    assert!(repo.member(SPACE, 999).await.unwrap().is_none());
    assert_eq!(repo.owner(SPACE).await.unwrap().user_id, OWNER);
}

#[tokio::test]
async fn registry_of_an_unknown_space_is_empty_and_skips_rows_that_do_not_decode() {
    let (db, repo) = with_space(Some(OWNER)).await;
    insert_member(&db, OWNER, "owner", 1, 0);
    db.exec(&format!(
        "INSERT INTO space_members (space_id, user_id, name, role, sign_pub, box_pub, key_version, added_at) \
         VALUES ('{SPACE}', {BOB}, 'Bob', 'member', '***', 'AAAA', 1, '{}')",
        to_db_datetime(&at(2)),
    ));
    let registry = repo.registry(SPACE).await.unwrap();
    assert_eq!(registry.members.keys().copied().collect::<Vec<_>>(), vec![OWNER]);
    assert!(repo.member(SPACE, BOB).await.unwrap().is_none());

    let empty = repo.registry("spc_BBBBBBBBBBBBBBBBBBBBBB").await.unwrap();
    assert_eq!(empty.owner_user_id, 0);
    assert!(empty.members.is_empty() && empty.owner_keys.is_empty());
}

#[tokio::test]
async fn members_list_the_owner_first_and_former_members_on_request() {
    let (db, repo) = with_space(Some(OWNER)).await;
    insert_member(&db, ALICE, "member", 3, 0);
    insert_member(&db, OWNER, "owner", 1, 5);
    insert_member(&db, BOB, "member", 5, 2);
    db.exec(&format!(
        "UPDATE space_members SET removed_at = '{}' WHERE user_id = {BOB}",
        to_db_datetime(&at(9))
    ));

    let active: Vec<i64> = repo
        .members(SPACE, false)
        .await
        .unwrap()
        .iter()
        .map(|m| m.user_id)
        .collect();
    assert_eq!(active, vec![OWNER, ALICE]);
    let all = repo.members(SPACE, true).await.unwrap();
    assert_eq!(
        all.iter().map(|m| m.user_id).collect::<Vec<_>>(),
        vec![OWNER, ALICE, BOB]
    );
    assert_eq!(all[2].removed_at, Some(at(9)));
    assert!(!repo.registry(SPACE).await.unwrap().member(BOB).unwrap().is_active());
}

#[tokio::test]
async fn keys_effects_rekey_remove_and_extend_the_owner_anchor() {
    let (db, repo) = with_space(Some(OWNER)).await;
    insert_member(&db, OWNER, "owner", 1, 0);
    insert_member(&db, ALICE, "member", 3, 1);
    insert_member(&db, BOB, "member", 5, 2);
    repo.anchor_owner_keys(SPACE, &owner_keys(&[(1, 1)])).await.unwrap();

    let effect = KeysEffect {
        epoch: 2,
        sender_user_id: OWNER,
        rekey: Some(Rekey {
            key_version: 2,
            sign_pub: vec![7; 32],
            box_pub: vec![8; 32],
            proof: vec![0; 64],
        }),
        readmission: Some(Readmission {
            user_id: ALICE,
            key_version: 2,
            sign_pub: vec![11; 32],
            box_pub: vec![12; 32],
        }),
        removed_user_ids: vec![BOB],
        grantees: BTreeMap::from([(OWNER, 2), (ALICE, 2)]),
    };
    repo.apply_keys_effect(SPACE, &effect, at(10), &[]).await.unwrap();

    let owner = repo.owner(SPACE).await.unwrap();
    assert_eq!(
        (owner.key_version, owner.sign_pub.clone(), owner.box_pub.clone()),
        (2, vec![7; 32], vec![8; 32])
    );
    let bob = repo.member(SPACE, BOB).await.unwrap().unwrap();
    assert_eq!(bob.removed_at, Some(at(10)));
    let alice = repo.member(SPACE, ALICE).await.unwrap().unwrap();
    assert_eq!(
        (alice.key_version, alice.sign_pub, alice.box_pub),
        (2, vec![11; 32], vec![12; 32]),
        "readmitted with other keys"
    );
    let anchor = repo.owner_keys(SPACE).await.unwrap().unwrap();
    assert_eq!(anchor.key_version, 2);
    assert_eq!(anchor.keys, BTreeMap::from([(1, vec![1; 32]), (2, vec![7; 32])]));
    assert_eq!(repo.registry(SPACE).await.unwrap().owner_keys, anchor.keys);

    // A later removal keeps the first removal time; a member's re-key leaves the anchor alone.
    let member_rekey = KeysEffect {
        epoch: 3,
        sender_user_id: ALICE,
        rekey: Some(Rekey {
            key_version: 3,
            sign_pub: vec![9; 32],
            box_pub: vec![10; 32],
            proof: vec![0; 64],
        }),
        readmission: None,
        removed_user_ids: vec![BOB],
        grantees: BTreeMap::new(),
    };
    repo.apply_keys_effect(SPACE, &member_rekey, at(20), &[]).await.unwrap();
    assert_eq!(repo.member(SPACE, BOB).await.unwrap().unwrap().removed_at, Some(at(10)));
    let alice = repo.member(SPACE, ALICE).await.unwrap().unwrap();
    assert_eq!((alice.key_version, alice.sign_pub), (3, vec![9; 32]));
    assert_eq!(repo.owner_keys(SPACE).await.unwrap().unwrap(), anchor);
}

#[tokio::test]
async fn a_keys_effect_and_its_sync_state_are_all_or_nothing() {
    let (db, repo) = with_space(Some(OWNER)).await;
    insert_member(&db, OWNER, "owner", 1, 0);
    insert_member(&db, ALICE, "member", 3, 1);
    repo.anchor_owner_keys(SPACE, &owner_keys(&[(1, 1)])).await.unwrap();
    let effect = KeysEffect {
        epoch: 2,
        sender_user_id: OWNER,
        rekey: Some(Rekey {
            key_version: 2,
            sign_pub: vec![7; 32],
            box_pub: vec![8; 32],
            proof: vec![0; 64],
        }),
        readmission: None,
        removed_user_ids: vec![ALICE],
        grantees: BTreeMap::from([(OWNER, 2)]),
    };
    let state = [
        (EPOCH_FLOOR, Some("floor".to_owned())),
        (SPACE_KEYS_MISSING, Some("missing".to_owned())),
    ];
    let stored = |key: &'static str| db.conn(move |conn| get_state(conn, key, SPACE).unwrap());

    // The last write of the transaction fails.
    db.exec(
        "CREATE TRIGGER boom BEFORE INSERT ON space_sync_state WHEN new.key = 'space.keys_missing' \
         BEGIN SELECT RAISE(ABORT, 'boom'); END",
    );
    repo.apply_keys_effect(SPACE, &effect, at(10), &state)
        .await
        .unwrap_err();
    assert_eq!(repo.owner(SPACE).await.unwrap().key_version, 1);
    assert_eq!(repo.owner_keys(SPACE).await.unwrap().unwrap(), owner_keys(&[(1, 1)]));
    assert_eq!(repo.member(SPACE, ALICE).await.unwrap().unwrap().removed_at, None);
    assert_eq!((stored(EPOCH_FLOOR), stored(SPACE_KEYS_MISSING)), (None, None));

    db.exec("DROP TRIGGER boom");
    repo.apply_keys_effect(SPACE, &effect, at(10), &state).await.unwrap();
    assert_eq!(repo.owner(SPACE).await.unwrap().key_version, 2);
    assert_eq!(
        repo.member(SPACE, ALICE).await.unwrap().unwrap().removed_at,
        Some(at(10))
    );
    assert_eq!(stored(EPOCH_FLOOR).as_deref(), Some("floor"));
    assert_eq!(stored(SPACE_KEYS_MISSING).as_deref(), Some("missing"));
    repo.apply_keys_effect(SPACE, &effect, at(10), &[(SPACE_KEYS_MISSING, None)])
        .await
        .unwrap();
    assert_eq!(stored(SPACE_KEYS_MISSING), None);
}

#[tokio::test]
async fn anchoring_merges_sets_the_owner_and_refuses_conflicts() {
    let (db, repo) = with_space(None).await;
    assert!(repo.owner_keys(SPACE).await.unwrap().is_none());
    let merged = repo.anchor_owner_keys(SPACE, &owner_keys(&[(1, 1)])).await.unwrap();
    assert_eq!(merged, owner_keys(&[(1, 1)]));
    assert_eq!(repo.get(SPACE).await.unwrap().unwrap().owner_user_id, Some(OWNER));

    let merged = repo.anchor_owner_keys(SPACE, &owner_keys(&[(2, 2)])).await.unwrap();
    assert_eq!(merged, owner_keys(&[(1, 1), (2, 2)]));

    let conflict = repo.anchor_owner_keys(SPACE, &owner_keys(&[(1, 9)])).await.unwrap_err();
    assert_eq!(conflict.code, "integrity_failed");
    let mut other_owner = owner_keys(&[(1, 1)]);
    other_owner.user_id = ALICE;
    assert_eq!(
        repo.anchor_owner_keys(SPACE, &other_owner).await.unwrap_err().code,
        "integrity_failed"
    );
    // A refused anchor changes nothing.
    assert_eq!(
        repo.owner_keys(SPACE).await.unwrap().unwrap(),
        owner_keys(&[(1, 1), (2, 2)])
    );
    assert_eq!(
        db.count(&format!("SELECT owner_user_id FROM spaces WHERE id = '{SPACE}'")),
        OWNER
    );
}

#[tokio::test]
async fn owner_before_genesis_is_space_member_not_found() {
    let (db, repo) = with_space(None).await;
    let error = repo.owner(SPACE).await.unwrap_err();
    assert_eq!(error.code, "space_member_not_found");
    assert_eq!(error.details.get("space_id").and_then(|v| v.as_str()), Some(SPACE));

    // The owner is known (anchored) but their row has not been applied yet.
    repo.anchor_owner_keys(SPACE, &owner_keys(&[(1, 1)])).await.unwrap();
    assert_eq!(repo.owner(SPACE).await.unwrap_err().code, "space_member_not_found");
    insert_member(&db, OWNER, "owner", 1, 0);
    assert_eq!(repo.owner(SPACE).await.unwrap().user_id, OWNER);
}

#[tokio::test]
async fn delete_forgets_the_row_with_its_members_and_invitations() {
    let (db, repo) = with_space(Some(OWNER)).await;
    insert_member(&db, OWNER, "owner", 1, 0);
    db.exec(&format!(
        "INSERT INTO space_invites (id, space_id, created_at, expires_at, state) \
         VALUES ('inv_1', '{SPACE}', '{0}', '{0}', 'open'); \
         INSERT INTO space_invite_requests (invite_id, user_id, name, is_contact, requested_at, state) \
         VALUES ('inv_1', {ALICE}, 'Alice', 0, '{0}', 'pending');",
        to_db_datetime(&at(0)),
    ));
    let mut other = shared_row(None);
    other.space_id = "spc_BBBBBBBBBBBBBBBBBBBBBB".into();
    repo.upsert(&other).await.unwrap();

    assert_eq!(
        repo.delete(PERSONAL_SPACE_ID).await.unwrap_err().code,
        "validation_failed"
    );
    repo.delete(SPACE).await.unwrap();
    assert!(repo.get(SPACE).await.unwrap().is_none());
    for table in ["space_members", "space_invites", "space_invite_requests"] {
        assert_eq!(db.count(&format!("SELECT COUNT(*) FROM {table}")), 0, "{table}");
    }
    assert_eq!(repo.list().await.unwrap().len(), 2);
    repo.delete(SPACE).await.unwrap();
}
