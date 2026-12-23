//! Tests of the personal shared-space entities (architecture `shared-spaces.md` § Personal entities).

use serde_json::{Map, Value, json};

use super::*;
use crate::errors::{INTEGRITY_FAILED, VALIDATION_FAILED};
use crate::security::VaultKeyring;
use crate::sync_codec::b64url_encode;

const SPACE: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
const OWNER: i64 = 1;

fn keyring_of(vault_id: &str, epochs: &[(i64, u8)], current: i64) -> VaultKeyring {
    let keys = epochs.iter().map(|(epoch, byte)| (*epoch, vec![*byte; 32])).collect();
    VaultKeyring::new(vault_id, current, keys).expect("keyring")
}

fn keyring(epochs: &[(i64, u8)], current: i64) -> VaultKeyring {
    keyring_of(SPACE, epochs, current)
}

fn member_keys(key_version: i64, byte: u8) -> MemberKeys {
    MemberKeys {
        key_version,
        sign_priv: vec![byte; 32],
        box_priv: vec![byte.wrapping_add(1); 32],
    }
}

fn secrets(key_version: i64, byte: u8, epochs: &[(i64, u8)]) -> MembershipSecrets {
    let current = epochs.iter().map(|(epoch, _)| *epoch).max().expect("an epoch");
    MembershipSecrets {
        member: member_keys(key_version, byte),
        keyring: keyring(epochs, current),
        pending: None,
    }
}

fn pending(epoch: i64, key_version: i64, byte: u8) -> PendingMemberKeys {
    PendingMemberKeys {
        epoch,
        keys: member_keys(key_version, byte),
    }
}

fn with_pending(mut value: MembershipSecrets, pending: Option<PendingMemberKeys>) -> MembershipSecrets {
    value.pending = pending;
    value
}

fn owner_key(version: i64) -> Vec<u8> {
    vec![100 + version as u8; 32]
}

fn owner_keys(versions: &[i64]) -> OwnerKeys {
    OwnerKeys {
        user_id: OWNER,
        key_version: versions.iter().copied().max().expect("a version"),
        keys: versions.iter().map(|version| (*version, owner_key(*version))).collect(),
    }
}

fn membership(name: &str, owner: OwnerKeys, left: Option<(&str, &str)>) -> MembershipFields {
    MembershipFields {
        files_channel_id: -1001,
        sync_channel_id: -1002,
        owner,
        name: Some(name.into()),
        color: Some("#ff8800".into()),
        role: "member".into(),
        joined_at: Some("2026-12-01T00:00:00.000000Z".into()),
        left_at: left.map(|(at, _)| at.to_string()),
        left_reason: left.map(|(_, reason)| reason.to_string()),
    }
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("object")
}

fn assert_code<T: std::fmt::Debug>(result: Result<T, DomainError>, code: &str) {
    assert_eq!(result.expect_err("an error").code, code);
}

// Names and references ---------------------------------------------------------------------------------------

#[test]
fn key_store_names() {
    let encoded = "spc_-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a-a";
    assert_eq!(keyring_store_name(SPACE), format!("space.{encoded}.keyring"));
    assert_eq!(member_store_name(SPACE), format!("space.{encoded}.member"));
    assert_eq!(pending_store_name(SPACE), format!("space.{encoded}.pending"));
    assert_eq!(invite_store_name("inv_1"), "space.invite.inv_1");
    assert_eq!(join_store_name("join_1"), "space.join.join_1");
}

#[test]
fn key_store_ids_are_lowercase_injective_and_fit() {
    let ids = ["spc_aB", "spc_Ab", "spc_ab", "spc_a-b", "spc_a--b", "spc_-ab", "spc_AB"];
    let encoded: std::collections::BTreeSet<String> = ids.iter().map(|id| key_store_id(id)).collect();
    assert_eq!(encoded.len(), ids.len());
    assert!(encoded.iter().all(|name| !name.bytes().any(|b| b.is_ascii_uppercase())));
    // The worst case of a real id (22 characters that all need escaping) stays within 64 bytes.
    let worst = format!("spc_{}", "-".repeat(22));
    assert!(keyring_store_name(&worst).len() <= 64);
    assert!(invite_store_name(&format!("inv_{}", "A".repeat(22))).len() <= 64);
    assert!(join_store_name(&format!("join_{}", "A".repeat(22))).len() <= 64);
}

#[test]
fn secret_refs_round_trip_and_nothing_else_is_one() {
    let name = member_store_name(SPACE);
    let reference = secret_ref(&name);
    assert_eq!(reference, json!({"$secret": name}));
    assert_eq!(secret_ref_name(&reference), Some(name.as_str()));
    for value in [
        json!({"$secret": 1}),
        json!({"$secret": "a", "other": 1}),
        json!({"secret": "a"}),
        json!({}),
        json!("space.x.member"),
        json!(null),
        json!(["$secret"]),
    ] {
        assert_eq!(secret_ref_name(&value), None, "{value}");
    }
}

// Keyrings ---------------------------------------------------------------------------------------------------

#[test]
fn keyrings_round_trip_through_json() {
    let ring = keyring(&[(1, 1), (2, 2), (3, 3)], 3);
    let value = keyring_to_json(&ring);
    assert_eq!(value["vault_id"], json!(SPACE));
    assert_eq!(value["current_epoch"], json!(3));
    assert_eq!(value["keys"]["2"], json!(b64url_encode(&[2; 32])));
    assert_eq!(keyring_from_json(&value).expect("keyring"), ring);
}

#[test]
fn malformed_keyrings_are_rejected() {
    let good = keyring_to_json(&keyring(&[(1, 1), (2, 2)], 2));
    let mut cases = vec![json!(null), json!("keyring"), json!([])];
    let edits: Vec<(&str, Option<Value>)> = vec![
        ("vault_id", None),
        ("vault_id", Some(json!(7))),
        ("vault_id", Some(json!(""))),
        ("current_epoch", None),
        ("current_epoch", Some(json!("2"))),
        ("current_epoch", Some(json!(5))),
        ("keys", None),
        ("keys", Some(json!([]))),
        (
            "keys",
            Some(json!({"one": b64url_encode(&[1; 32]), "2": b64url_encode(&[2; 32])})),
        ),
        ("keys", Some(json!({"1": "!!!", "2": b64url_encode(&[2; 32])}))),
        ("keys", Some(json!({"1": 1, "2": b64url_encode(&[2; 32])}))),
        (
            "keys",
            Some(json!({"1": b64url_encode(&[1; 16]), "2": b64url_encode(&[2; 32])})),
        ),
    ];
    for (field, value) in edits {
        let mut edited = good.clone();
        let map = edited.as_object_mut().expect("object");
        match value {
            Some(value) => {
                map.insert(field.into(), value);
            }
            None => {
                map.remove(field);
            }
        }
        cases.push(edited);
    }
    for case in cases {
        assert_code(keyring_from_json(&case), VALIDATION_FAILED);
    }
}

#[test]
fn keyrings_merge_by_union() {
    let local = keyring(&[(1, 1), (2, 2)], 2);
    let remote = keyring(&[(2, 2), (3, 3)], 3);
    let expected = keyring(&[(1, 1), (2, 2), (3, 3)], 3);
    assert_eq!(merge_keyrings(&local, &remote).expect("merge"), expected);
    assert_eq!(merge_keyrings(&remote, &local).expect("merge"), expected);
    assert_eq!(merge_keyrings(&local, &local).expect("merge"), local);
    // A keyring that holds less is not shrunk by the merge.
    let older = keyring(&[(1, 1)], 1);
    assert_eq!(merge_keyrings(&local, &older).expect("merge"), local);
}

#[test]
fn keyrings_that_disagree_do_not_merge() {
    let local = keyring(&[(1, 1), (2, 2)], 2);
    let conflict = keyring(&[(2, 9)], 2);
    assert_code(merge_keyrings(&local, &conflict), INTEGRITY_FAILED);
    assert_code(merge_keyrings(&conflict, &local), INTEGRITY_FAILED);
    let other_space = keyring_of("spc_BBBBBBBBBBBBBBBBBBBBBB", &[(3, 3)], 3);
    assert_code(merge_keyrings(&local, &other_space), INTEGRITY_FAILED);
}

// Member keys and secrets ------------------------------------------------------------------------------------

#[test]
fn member_keys_round_trip_and_validate() {
    let keys = member_keys(2, 5);
    assert_eq!(MemberKeys::from_json(&keys.to_json()).expect("keys"), keys);
    let debug = format!("{keys:?}");
    assert!(
        !debug.contains(&b64url_encode(&keys.sign_priv)) && !debug.contains("sign_priv"),
        "{debug}"
    );
    for broken in [
        json!({"key_version": 0, "sign_priv": b64url_encode(&[1; 32]), "box_priv": b64url_encode(&[2; 32])}),
        json!({"key_version": 1, "sign_priv": b64url_encode(&[1; 31]), "box_priv": b64url_encode(&[2; 32])}),
        json!({"key_version": 1, "sign_priv": b64url_encode(&[1; 32]), "box_priv": b64url_encode(&[2; 33])}),
        json!({"key_version": 1, "sign_priv": "!!", "box_priv": b64url_encode(&[2; 32])}),
        json!({"sign_priv": b64url_encode(&[1; 32]), "box_priv": b64url_encode(&[2; 32])}),
        json!("keys"),
    ] {
        assert_code(MemberKeys::from_json(&broken), VALIDATION_FAILED);
    }
}

#[test]
fn membership_secrets_round_trip() {
    let value = secrets(2, 5, &[(1, 1), (2, 2)]);
    let json = value.to_json();
    assert_eq!(json["key_version"], json!(2));
    assert_eq!(json["keyring"]["current_epoch"], json!(2));
    assert_eq!(MembershipSecrets::from_json(&json).expect("secrets"), value);
    let mut without_keyring = json.clone();
    without_keyring.as_object_mut().expect("object").remove("keyring");
    assert_code(MembershipSecrets::from_json(&without_keyring), VALIDATION_FAILED);
}

#[test]
fn secrets_merge_keeps_the_highest_key_version() {
    let old = secrets(1, 5, &[(1, 1)]);
    let new = secrets(2, 6, &[(1, 1), (2, 2)]);
    for (local, remote) in [(&old, &new), (&new, &old)] {
        let merged = merge_secrets(local, remote).expect("merge");
        assert_eq!(merged.member, member_keys(2, 6));
        assert_eq!(merged.keyring, keyring(&[(1, 1), (2, 2)], 2));
    }
    // Newer member keys, older keyring: each part merges on its own.
    let mixed = secrets(3, 7, &[(1, 1)]);
    let merged = merge_secrets(&new, &mixed).expect("merge");
    assert_eq!(merged.member, member_keys(3, 7));
    assert_eq!(merged.keyring, keyring(&[(1, 1), (2, 2)], 2));
    assert_eq!(merge_secrets(&new, &new).expect("merge"), new);
}

#[test]
fn secrets_that_disagree_do_not_merge() {
    let one = secrets(2, 5, &[(1, 1)]);
    let other = secrets(2, 6, &[(1, 1)]);
    assert_code(merge_secrets(&one, &other), INTEGRITY_FAILED);
    let keyring_conflict = secrets(2, 5, &[(1, 9)]);
    assert_code(merge_secrets(&one, &keyring_conflict), INTEGRITY_FAILED);
}

#[test]
fn pending_member_keys_round_trip_and_validate() {
    let value = pending(3, 2, 5);
    let json = value.to_json();
    assert_eq!(json["epoch"], json!(3));
    assert_eq!(json["key_version"], json!(2));
    assert_eq!(PendingMemberKeys::from_json(&json).expect("pending"), value);
    let debug = format!("{value:?}");
    assert!(debug.contains("epoch") && !debug.contains("sign_priv"), "{debug}");
    for epoch in [json!(0), json!(-1), json!("3"), Value::Null] {
        let mut broken = json.clone();
        broken["epoch"] = epoch;
        assert_code(PendingMemberKeys::from_json(&broken), VALIDATION_FAILED);
    }
    let mut without_epoch = json.clone();
    without_epoch.as_object_mut().expect("object").remove("epoch");
    assert_code(PendingMemberKeys::from_json(&without_epoch), VALIDATION_FAILED);
    let mut broken_keys = json;
    broken_keys["sign_priv"] = json!("!!");
    assert_code(PendingMemberKeys::from_json(&broken_keys), VALIDATION_FAILED);
}

#[test]
fn membership_secrets_carry_pending_keys_only_when_present() {
    let plain = secrets(2, 5, &[(1, 1), (2, 2)]);
    let json = plain.to_json();
    assert!(json.get("pending").is_none(), "{json}");
    let mut null_pending = json.clone();
    null_pending["pending"] = Value::Null;
    assert_eq!(MembershipSecrets::from_json(&null_pending).expect("secrets"), plain);

    let carried = with_pending(plain, Some(pending(3, 3, 7)));
    let json = carried.to_json();
    assert_eq!(json["pending"]["epoch"], json!(3));
    assert_eq!(MembershipSecrets::from_json(&json).expect("secrets"), carried);

    let mut invalid_pending = json;
    invalid_pending["pending"]["epoch"] = json!(0);
    assert_code(MembershipSecrets::from_json(&invalid_pending), VALIDATION_FAILED);
    invalid_pending["pending"] = json!("keys");
    assert_code(MembershipSecrets::from_json(&invalid_pending), VALIDATION_FAILED);
}

#[test]
fn secrets_merge_keeps_the_newer_pending_keys() {
    let base = secrets(2, 5, &[(1, 1), (2, 2)]);
    let older = with_pending(base.clone(), Some(pending(3, 3, 7)));
    let newer = with_pending(base.clone(), Some(pending(4, 4, 8)));
    for (local, remote) in [(&older, &newer), (&newer, &older)] {
        assert_eq!(
            merge_secrets(local, remote).expect("merge").pending,
            Some(pending(4, 4, 8))
        );
    }
    for (local, remote) in [(&base, &older), (&older, &base)] {
        assert_eq!(
            merge_secrets(local, remote).expect("merge").pending,
            Some(pending(3, 3, 7))
        );
    }
    // Same epoch, the higher key version wins.
    let higher_version = with_pending(base.clone(), Some(pending(3, 4, 9)));
    assert_eq!(
        merge_secrets(&older, &higher_version).expect("merge").pending,
        Some(pending(3, 4, 9))
    );
    assert_eq!(merge_secrets(&base, &base).expect("merge").pending, None);
}

#[test]
fn secrets_merge_drops_promoted_pending_keys() {
    let waiting = with_pending(secrets(2, 5, &[(1, 1), (2, 2)]), Some(pending(3, 3, 7)));
    let promoted = secrets(3, 7, &[(1, 1), (2, 2), (3, 3)]);
    for (local, remote) in [(&waiting, &promoted), (&promoted, &waiting)] {
        let merged = merge_secrets(local, remote).expect("merge");
        assert_eq!(merged.member, member_keys(3, 7));
        assert_eq!(merged.pending, None);
    }
    // Pending keys older than the member keys on the same copy are dropped too.
    let stale = with_pending(secrets(4, 6, &[(1, 1)]), Some(pending(3, 3, 7)));
    assert_eq!(merge_secrets(&stale, &stale).expect("merge").pending, None);
}

#[test]
fn secrets_merge_keeps_local_pending_keys_on_a_same_epoch_conflict() {
    let base = secrets(2, 5, &[(1, 1), (2, 2)]);
    let local = with_pending(base.clone(), Some(pending(3, 3, 7)));
    let remote = with_pending(base, Some(pending(3, 3, 8)));
    assert_eq!(
        merge_secrets(&local, &remote).expect("merge").pending,
        Some(pending(3, 3, 7))
    );
    assert_eq!(
        merge_secrets(&remote, &local).expect("merge").pending,
        Some(pending(3, 3, 8))
    );
}

// Owner keys -------------------------------------------------------------------------------------------------

#[test]
fn owner_keys_round_trip_and_validate() {
    let owner = owner_keys(&[1, 2]);
    let value = owner.to_json();
    assert_eq!(value["user_id"], json!(OWNER));
    assert_eq!(value["keys"]["2"], json!(b64url_encode(&owner_key(2))));
    assert_eq!(OwnerKeys::from_json(&value).expect("owner"), owner);
    let key_text = b64url_encode(&owner_key(1));
    for broken in [
        json!({"user_id": 1, "key_version": 2, "keys": {"1": key_text}}),
        json!({"user_id": 1, "key_version": 0, "keys": {"0": key_text}}),
        json!({"user_id": 1, "key_version": 1, "keys": {"1": b64url_encode(&[1; 16])}}),
        json!({"user_id": 1, "key_version": 1, "keys": {"v1": key_text}}),
        json!({"user_id": 1, "key_version": 1, "keys": {"1": "!!"}}),
        json!({"key_version": 1, "keys": {"1": key_text}}),
        json!({"user_id": 1, "key_version": 1}),
        json!(null),
    ] {
        assert_code(OwnerKeys::from_json(&broken), VALIDATION_FAILED);
    }
}

#[test]
fn owner_keys_merge_by_union_and_never_disagree() {
    let local = owner_keys(&[1]);
    let remote = owner_keys(&[1, 2]);
    assert_eq!(local.merge(&remote).expect("merge"), remote);
    assert_eq!(remote.merge(&local).expect("merge"), remote);
    let gap = owner_keys(&[1, 3]);
    assert_eq!(remote.merge(&gap).expect("merge"), owner_keys(&[1, 2, 3]));
    let mut conflict = owner_keys(&[1, 2]);
    conflict.keys.insert(2, vec![9; 32]);
    assert_code(
        local.merge(&conflict).and_then(|merged| merged.merge(&remote)),
        INTEGRITY_FAILED,
    );
    assert_code(remote.merge(&conflict), INTEGRITY_FAILED);
    let other_user = OwnerKeys {
        user_id: 7,
        ..owner_keys(&[1])
    };
    assert_code(local.merge(&other_user), INTEGRITY_FAILED);
}

// The space_membership entity --------------------------------------------------------------------------------

#[test]
fn membership_fields_round_trip() {
    let full = membership(
        "Casa",
        owner_keys(&[1, 2]),
        Some(("2026-12-05T00:00:00.000000Z", "removed")),
    );
    let fields = full.to_fields();
    assert!(!fields.contains_key(MEMBERSHIP_KEYS_FIELD));
    assert_eq!(fields["layout"], json!({"files": -1001, "sync": -1002}));
    assert_eq!(MembershipFields::from_fields(&fields).expect("fields"), full);
    assert!(full.has_ended());

    let sparse = MembershipFields {
        name: None,
        color: None,
        joined_at: None,
        role: "owner".into(),
        ..membership("x", owner_keys(&[1]), None)
    };
    let fields = sparse.to_fields();
    assert_eq!(fields["name"], Value::Null);
    assert_eq!(MembershipFields::from_fields(&fields).expect("fields"), sparse);
    assert!(!sparse.has_ended());
    for reason in LEFT_REASONS {
        let ended = membership("x", owner_keys(&[1]), Some(("2026-12-05T00:00:00.000000Z", reason)));
        assert_eq!(
            MembershipFields::from_fields(&ended.to_fields()).expect("fields"),
            ended
        );
    }
}

#[test]
fn malformed_membership_fields_are_rejected() {
    let good = membership("Casa", owner_keys(&[1]), None).to_fields();
    let edits: Vec<(&str, Option<Value>)> = vec![
        ("role", Some(json!("admin"))),
        ("role", None),
        ("left_reason", Some(json!("kicked"))),
        ("layout", None),
        ("layout", Some(json!({"files": -1001}))),
        ("layout", Some(json!({"files": "a", "sync": -1002}))),
        ("owner", None),
        ("owner", Some(json!({"user_id": 1}))),
    ];
    for (field, value) in edits {
        let mut fields = good.clone();
        match value {
            Some(value) => {
                fields.insert(field.into(), value);
            }
            None => {
                fields.remove(field);
            }
        }
        assert_code(MembershipFields::from_fields(&fields), VALIDATION_FAILED);
    }
}

type Merged = (MembershipFields, Option<MembershipSecrets>, bool);

fn merge(
    local: Option<(&MembershipFields, Option<&MembershipSecrets>)>,
    remote: (&MembershipFields, Option<&MembershipSecrets>),
    remote_wins: bool,
) -> Merged {
    merge_membership(local, remote, remote_wins).expect("merge")
}

#[test]
fn a_first_membership_is_taken_as_received() {
    let live = membership("Casa", owner_keys(&[1]), None);
    let keys = secrets(1, 5, &[(1, 1)]);
    for remote_wins in [true, false] {
        assert_eq!(
            merge(None, (&live, Some(&keys)), remote_wins),
            (live.clone(), Some(keys.clone()), false)
        );
        assert_eq!(merge(None, (&live, None), remote_wins), (live.clone(), None, false));
    }
    let ended = membership("Casa", owner_keys(&[1]), Some(("2026-12-05T00:00:00.000000Z", "left")));
    assert_eq!(merge(None, (&ended, Some(&keys)), true), (ended.clone(), None, false));
}

#[test]
fn a_tombstone_wins_in_both_directions_and_clears_the_keys() {
    let live = membership("Casa", owner_keys(&[1]), None);
    let ended = membership("Casa", owner_keys(&[1]), Some(("2026-12-05T00:00:00.000000Z", "left")));
    let keys = secrets(1, 5, &[(1, 1)]);
    for remote_wins in [true, false] {
        // The local copy ended: the received live copy cannot undo it, and the tombstone is published again.
        let (fields, secrets, republish) = merge(Some((&ended, None)), (&live, Some(&keys)), remote_wins);
        assert_eq!(fields.left_at, ended.left_at, "remote_wins={remote_wins}");
        assert_eq!(fields.left_reason, ended.left_reason);
        assert!(fields.has_ended());
        assert_eq!(secrets, None);
        assert!(republish);
        // The received copy ended: the local keys go.
        let (fields, secrets, republish) = merge(Some((&live, Some(&keys))), (&ended, None), remote_wins);
        assert_eq!(fields.left_at, ended.left_at, "remote_wins={remote_wins}");
        assert_eq!(fields.left_reason, ended.left_reason);
        assert_eq!(secrets, None);
        assert!(!republish);
        // Both ended.
        let (fields, secrets, republish) = merge(Some((&ended, None)), (&ended, None), remote_wins);
        assert!(fields.has_ended() && secrets.is_none() && !republish);
    }
}

#[test]
fn plain_fields_follow_the_newer_copy() {
    let keys = secrets(1, 5, &[(1, 1)]);
    let local = membership("Casa", owner_keys(&[1]), None);
    let remote = membership("Hogar", owner_keys(&[1]), None);
    let (fields, secrets, republish) = merge(Some((&local, Some(&keys))), (&remote, Some(&keys)), true);
    assert_eq!(fields, remote);
    assert_eq!(secrets, Some(keys.clone()));
    assert!(!republish);
    // The local copy is newer: it keeps its name and publishes it again.
    let (fields, _, republish) = merge(Some((&local, Some(&keys))), (&remote, Some(&keys)), false);
    assert_eq!(fields, local);
    assert!(republish);
}

#[test]
fn equal_copies_are_not_published_again() {
    let keys = secrets(2, 5, &[(1, 1), (2, 2)]);
    let fields = membership("Casa", owner_keys(&[1, 2]), None);
    for remote_wins in [true, false] {
        let merged = merge(Some((&fields, Some(&keys))), (&fields, Some(&keys)), remote_wins);
        assert_eq!(
            merged,
            (fields.clone(), Some(keys.clone()), false),
            "remote_wins={remote_wins}"
        );
        let merged = merge(Some((&fields, None)), (&fields, None), remote_wins);
        assert_eq!(merged, (fields.clone(), None, false));
    }
}

#[test]
fn a_device_holding_more_publishes_again() {
    let fields = membership("Casa", owner_keys(&[1]), None);
    let base = secrets(1, 5, &[(1, 1)]);

    // An extra keyring epoch.
    let more_epochs = secrets(1, 5, &[(1, 1), (2, 2)]);
    let (_, secrets_out, republish) = merge(Some((&fields, Some(&more_epochs))), (&fields, Some(&base)), true);
    assert_eq!(secrets_out, Some(more_epochs.clone()));
    assert!(republish);
    let (_, secrets_out, republish) = merge(Some((&fields, Some(&base))), (&fields, Some(&more_epochs)), true);
    assert_eq!(secrets_out, Some(more_epochs.clone()));
    assert!(!republish, "the received copy already holds everything");

    // Newer member keys.
    let newer = secrets(2, 6, &[(1, 1)]);
    let (_, secrets_out, republish) = merge(Some((&fields, Some(&newer))), (&fields, Some(&base)), true);
    assert_eq!(secrets_out.map(|merged| merged.member), Some(member_keys(2, 6)));
    assert!(republish);
    let (_, _, republish) = merge(Some((&fields, Some(&base))), (&fields, Some(&newer)), true);
    assert!(!republish);

    // An extra owner key.
    let more_owner = membership("Casa", owner_keys(&[1, 2]), None);
    let (merged, _, republish) = merge(Some((&more_owner, Some(&base))), (&fields, Some(&base)), true);
    assert_eq!(merged.owner, owner_keys(&[1, 2]));
    assert!(republish);
    let (merged, _, republish) = merge(Some((&fields, Some(&base))), (&more_owner, Some(&base)), true);
    assert_eq!(merged.owner, owner_keys(&[1, 2]));
    assert!(!republish);

    // Keys only this device holds.
    let (_, secrets_out, republish) = merge(Some((&fields, Some(&base))), (&fields, None), true);
    assert_eq!(secrets_out, Some(base.clone()));
    assert!(republish);
    let (_, secrets_out, republish) = merge(Some((&fields, None)), (&fields, Some(&base)), true);
    assert_eq!(secrets_out, Some(base.clone()));
    assert!(!republish);
}

#[test]
fn conflicting_memberships_do_not_merge() {
    let fields = membership("Casa", owner_keys(&[1]), None);
    let one = secrets(1, 5, &[(1, 1)]);
    let other = secrets(1, 6, &[(1, 1)]);
    assert_code(
        merge_membership(Some((&fields, Some(&one))), (&fields, Some(&other)), true),
        INTEGRITY_FAILED,
    );
    let other_owner = membership(
        "Casa",
        OwnerKeys {
            user_id: 7,
            ..owner_keys(&[1])
        },
        None,
    );
    assert_code(
        merge_membership(Some((&fields, None)), (&other_owner, None), true),
        INTEGRITY_FAILED,
    );
}

// The space_invite entity ------------------------------------------------------------------------------------

fn invite(state: &str) -> InviteFields {
    InviteFields {
        space_id: SPACE.into(),
        created_at: "2026-12-01T00:00:00.000000Z".into(),
        expires_at: "2026-12-08T00:00:00.000000Z".into(),
        sync_link: Some("https://t.me/+sync".into()),
        files_link: None,
        state: state.into(),
        approved_user_id: Some(7),
    }
}

#[test]
fn invite_fields_round_trip() {
    for state in INVITE_STATES {
        let fields = invite(state);
        let map = fields.to_fields();
        assert!(!map.contains_key(INVITE_SECRET_FIELD));
        assert_eq!(InviteFields::from_fields(&map).expect("invite"), fields);
        assert_eq!(
            fields.is_finished(),
            matches!(state, "completed" | "revoked" | "expired"),
            "{state}"
        );
    }
    let open = InviteFields {
        sync_link: None,
        approved_user_id: None,
        ..invite("open")
    };
    assert_eq!(InviteFields::from_fields(&open.to_fields()).expect("invite"), open);
}

#[test]
fn malformed_invites_are_rejected() {
    let good = invite("open").to_fields();
    for (field, value) in [
        ("state", Some(json!("pending"))),
        ("state", None),
        ("space_id", None),
        ("created_at", Some(json!(1))),
        ("expires_at", None),
    ] {
        let mut fields = good.clone();
        match value {
            Some(value) => {
                fields.insert(field.into(), value);
            }
            None => {
                fields.remove(field);
            }
        }
        assert_code(InviteFields::from_fields(&fields), VALIDATION_FAILED);
    }
    assert_code(InviteFields::from_fields(&object(json!({}))), VALIDATION_FAILED);
}
