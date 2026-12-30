//! Table-driven, exhaustive tests of the shared-space rules. Every oracle below is written from the architecture
//! text (`shared-spaces.md` § Who may write what, § Keys messages, § Space header), not from the implementation.

use std::collections::BTreeMap;

use chrono::{TimeZone, Utc};
use serde_json::{Map, Value, json};

use super::*;
use crate::space_crypto::test_verifier::{FakeVerifier, fake_sign};
use crate::space_crypto::{SIG_FIELD, document_signing_message, rekey_proof_message};
use crate::spaces::SpaceRole;
use crate::sync::{SyncEntity, SyncOpKind, SyncOperation};
use crate::sync_codec::b64url_encode;

const SPACE: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
const OTHER_SPACE: &str = "spc_BBBBBBBBBBBBBBBBBBBBBB";
const OWNER: i64 = 1;
/// A member (in the purge tables, the usual creator).
const A: i64 = 2;
/// Another member.
const B: i64 = 3;
const LEFT: i64 = 4;
const STRANGER: i64 = 9;
const STAMP: &str = "2026-12-01T00:00:00.000000Z";

fn key(byte: u8) -> Vec<u8> {
    vec![byte; 32]
}

fn entry(user_id: i64, role: SpaceRole, sign_byte: u8, key_version: i64) -> MemberEntry {
    MemberEntry {
        user_id,
        role,
        sign_pub: key(sign_byte),
        box_pub: key(sign_byte + 10),
        key_version,
        removed: false,
        left: false,
    }
}

/// Owner (sign key 1), A (2) and B (3), all at key version 1; the owner's v1 key is anchored.
fn registry() -> Registry {
    let mut members = BTreeMap::new();
    members.insert(OWNER, entry(OWNER, SpaceRole::Owner, 1, 1));
    members.insert(A, entry(A, SpaceRole::Member, 2, 1));
    members.insert(B, entry(B, SpaceRole::Member, 3, 1));
    Registry {
        space_id: SPACE.into(),
        owner_user_id: OWNER,
        members,
        owner_keys: BTreeMap::from([(1, key(1))]),
    }
}

fn op(entity: SyncEntity, entity_id: &str, kind: SyncOpKind, fields: Map<String, Value>) -> SyncOperation {
    SyncOperation {
        op_id: "op_1".into(),
        hlc: "0000000000000001-000000-dev_test".into(),
        device_id: "dev_test".into(),
        entity,
        entity_id: entity_id.into(),
        kind,
        fields,
    }
}

fn fields(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("object")
}

// authorize_op over every entity -----------------------------------------------------------------------------

/// The table of § Who may write what. Member ops here are `{"name"}` on B's row.
fn expected_op(entity: SyncEntity, kind: SyncOpKind, signer: i64, target: &OpTarget) -> Result<(), OpRefusal> {
    let is_owner = signer == OWNER;
    let purge = kind == SyncOpKind::Purge;
    match entity.as_str() {
        // Personal-only entities never belong to a shared space.
        "device" | "space_membership" | "space_invite" | "person" => Err(OpRefusal::WrongSpace),
        "space" => {
            if purge {
                Err(OpRefusal::Immutable)
            } else if is_owner {
                Ok(())
            } else {
                Err(OpRefusal::OwnerRequired)
            }
        }
        "member" => {
            if purge {
                Err(OpRefusal::Immutable)
            } else if !target.exists {
                // Creating a row is the owner's, and needs role + keys (absent here).
                if is_owner {
                    Err(OpRefusal::Invalid)
                } else {
                    Err(OpRefusal::OwnerRequired)
                }
            } else if signer == B || is_owner {
                Ok(())
            } else {
                Err(OpRefusal::SelfRequired)
            }
        }
        "thumbnail_pack" => Ok(()),
        "folder" | "asset" | "album" | "album_item" | "asset_source" | "blob" | "thumbnail" | "asset_index" => {
            if !purge || is_owner || target.creator == Some(signer) {
                Ok(())
            } else {
                Err(OpRefusal::CreatorRequired)
            }
        }
        other => panic!("the architecture table has no rule for entity {other}"),
    }
}

#[test]
fn authorize_op_matches_the_table_for_every_entity_kind_signer_and_target() {
    let registry = registry();
    let mut cases = 0;
    for entity in SyncEntity::ALL.iter().copied() {
        for kind in [SyncOpKind::Upsert, SyncOpKind::Purge] {
            let (entity_id, op_fields) = match (entity, kind) {
                (_, SyncOpKind::Purge) => (
                    match entity {
                        SyncEntity::Space => SPACE.to_string(),
                        SyncEntity::Member => B.to_string(),
                        _ => "ent_1".to_string(),
                    },
                    Map::new(),
                ),
                (SyncEntity::Space, _) => (SPACE.to_string(), fields(json!({"name": "Familia"}))),
                (SyncEntity::Member, _) => (B.to_string(), fields(json!({"name": "Bea"}))),
                _ => ("ent_1".to_string(), Map::new()),
            };
            let operation = op(entity, &entity_id, kind, op_fields);
            for signer in [OWNER, A, B] {
                for exists in [true, false] {
                    for creator in [None, Some(OWNER), Some(A), Some(B)] {
                        let target = OpTarget {
                            exists,
                            creator,
                            ..OpTarget::default()
                        };
                        let actual = authorize_op(&operation, signer, &registry, &target);
                        let expected = expected_op(entity, kind, signer, &target);
                        assert_eq!(
                            actual, expected,
                            "{entity} {kind} by {signer}, exists={exists}, creator={creator:?}"
                        );
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, SyncEntity::ALL.len() * 2 * 3 * 2 * 4);
}

#[test]
fn authorize_op_spot_checks() {
    let registry = registry();
    let purge = op(SyncEntity::Asset, "ast_1", SyncOpKind::Purge, Map::new());
    let by_a = OpTarget {
        exists: true,
        creator: Some(A),
        ..OpTarget::default()
    };
    assert_eq!(authorize_op(&purge, A, &registry, &by_a), Ok(()));
    assert_eq!(authorize_op(&purge, OWNER, &registry, &by_a), Ok(()));
    assert_eq!(
        authorize_op(&purge, B, &registry, &by_a),
        Err(OpRefusal::CreatorRequired)
    );
    let unknown_creator = OpTarget {
        exists: true,
        creator: None,
        ..OpTarget::default()
    };
    assert_eq!(
        authorize_op(&purge, A, &registry, &unknown_creator),
        Err(OpRefusal::CreatorRequired)
    );
    let trash = op(
        SyncEntity::Asset,
        "ast_1",
        SyncOpKind::Upsert,
        fields(json!({"deleted_at": STAMP})),
    );
    assert_eq!(authorize_op(&trash, B, &registry, &by_a), Ok(()));
    let other_space = op(
        SyncEntity::Space,
        OTHER_SPACE,
        SyncOpKind::Upsert,
        fields(json!({"name": "x"})),
    );
    assert_eq!(
        authorize_op(&other_space, OWNER, &registry, &by_a),
        Err(OpRefusal::WrongSpace)
    );
}

#[test]
fn may_purge_is_owner_or_creator() {
    let registry = registry();
    for user in [OWNER, A, B] {
        for creator in [None, Some(OWNER), Some(A), Some(B)] {
            assert_eq!(
                may_purge(&registry, user, creator),
                user == OWNER || creator == Some(user)
            );
        }
    }
}

// member ops -------------------------------------------------------------------------------------------------

const MEMBER_FIELDS: [&str; 9] = [
    "name",
    "username",
    "role",
    "removed_at",
    "left_at",
    "added_at",
    "sign_pub",
    "box_pub",
    "key_version",
];

fn expected_role(subject: i64) -> &'static str {
    if subject == OWNER { "owner" } else { "member" }
}

fn member_value(field: &str, subject: i64, role_ok: bool) -> Value {
    match field {
        "name" => json!("Ana"),
        "username" => json!("ana"),
        "role" => {
            let role = expected_role(subject);
            let wrong = if role == "owner" { "member" } else { "owner" };
            json!(if role_ok { role } else { wrong })
        }
        "removed_at" | "left_at" | "added_at" => json!(STAMP),
        "sign_pub" => json!(b64url_encode(&key(40))),
        "box_pub" => json!(b64url_encode(&key(41))),
        "key_version" => json!(1),
        other => panic!("unknown member field {other}"),
    }
}

fn non_null(fields: &Map<String, Value>, field: &str) -> bool {
    fields.get(field).is_some_and(|value| !value.is_null())
}

/// Every refusal the rule text gives (empty = accepted). Creating a row yields at most one (a chain of checks:
/// owner, then role and keys, then the protected fields); an existing row yields one per offending field.
fn expected_member(fields: &Map<String, Value>, signer: i64, subject: i64, exists: bool) -> Vec<OpRefusal> {
    let is_owner = signer == OWNER;
    if !exists {
        if !is_owner {
            return vec![OpRefusal::OwnerRequired];
        }
        if fields.get("role").and_then(Value::as_str) != Some(expected_role(subject)) {
            return vec![OpRefusal::Invalid];
        }
        if ["sign_pub", "box_pub", "key_version"]
            .iter()
            .any(|field| !fields.contains_key(*field))
        {
            return vec![OpRefusal::Invalid];
        }
        if non_null(fields, "left_at") || (subject == OWNER && non_null(fields, "removed_at")) {
            return vec![OpRefusal::OwnerProtected];
        }
        return Vec::new();
    }
    let mut refusals = Vec::new();
    for field in fields.keys() {
        let refusal = match field.as_str() {
            "sign_pub" | "box_pub" | "key_version" => Some(OpRefusal::Immutable),
            "role" if !is_owner => Some(OpRefusal::OwnerRequired),
            "role" if fields[field].as_str() != Some(expected_role(subject)) => Some(OpRefusal::OwnerProtected),
            "removed_at" | "added_at" if !is_owner => Some(OpRefusal::OwnerRequired),
            "removed_at" if subject == OWNER && non_null(fields, field) => Some(OpRefusal::OwnerProtected),
            "name" | "username" if signer != subject && !is_owner => Some(OpRefusal::SelfRequired),
            "left_at" if signer != subject => Some(OpRefusal::SelfRequired),
            "left_at" if subject == OWNER => Some(OpRefusal::OwnerProtected),
            _ => None,
        };
        refusals.extend(refusal);
    }
    refusals
}

#[test]
fn member_ops_follow_the_rules_for_every_field_subset() {
    let registry = registry();
    let mut cases = 0;
    for mask in 0u32..(1 << MEMBER_FIELDS.len()) {
        let present: Vec<&str> = MEMBER_FIELDS
            .iter()
            .enumerate()
            .filter(|(bit, _)| mask & (1 << bit) != 0)
            .map(|(_, field)| *field)
            .collect();
        let role_choices: &[bool] = if present.contains(&"role") {
            &[true, false]
        } else {
            &[true]
        };
        for &role_ok in role_choices {
            for subject in [OWNER, A] {
                let op_fields: Map<String, Value> = present
                    .iter()
                    .map(|field| ((*field).to_string(), member_value(field, subject, role_ok)))
                    .collect();
                let operation = op(
                    SyncEntity::Member,
                    &subject.to_string(),
                    SyncOpKind::Upsert,
                    op_fields.clone(),
                );
                let signers: &[i64] = if subject == OWNER { &[OWNER, B] } else { &[OWNER, A, B] };
                for &signer in signers {
                    for exists in [true, false] {
                        let target = OpTarget {
                            exists,
                            ..OpTarget::default()
                        };
                        let actual = authorize_op(&operation, signer, &registry, &target);
                        let expected = expected_member(&op_fields, signer, subject, exists);
                        let label =
                            format!("{present:?} role_ok={role_ok} subject={subject} signer={signer} exists={exists}");
                        if !exists || present.len() == 1 {
                            assert_eq!(
                                actual,
                                expected.first().map_or(Ok(()), |refusal| Err(*refusal)),
                                "{label}"
                            );
                        } else {
                            assert_eq!(
                                actual.is_ok(),
                                expected.is_empty(),
                                "{label}: {actual:?} vs {expected:?}"
                            );
                            if let Err(refusal) = actual {
                                assert!(expected.contains(&refusal), "{label}: {refusal:?} not in {expected:?}");
                            }
                        }
                        cases += 1;
                    }
                }
            }
        }
    }
    // 2^9 subsets, half of them with two role values; 5 (subject, signer) pairs; 2 targets.
    assert_eq!(cases, (256 + 256 * 2) * 5 * 2);
}

#[test]
fn member_rows_are_never_purged_and_ids_must_be_numeric() {
    let registry = registry();
    for subject in [OWNER, A, STRANGER] {
        let purge = op(SyncEntity::Member, &subject.to_string(), SyncOpKind::Purge, Map::new());
        for signer in [OWNER, A, B] {
            for exists in [true, false] {
                let target = OpTarget {
                    exists,
                    creator: Some(signer),
                    ..OpTarget::default()
                };
                assert_eq!(
                    authorize_op(&purge, signer, &registry, &target),
                    Err(OpRefusal::Immutable)
                );
            }
        }
    }
    for kind in [SyncOpKind::Upsert, SyncOpKind::Purge] {
        let op_fields = if kind == SyncOpKind::Upsert {
            fields(json!({"name": "x"}))
        } else {
            Map::new()
        };
        let other_spellings = [format!("+{A}"), format!("0{A}")];
        for entity_id in ["abc", "1.5", "", &other_spellings[0], &other_spellings[1]] {
            let operation = op(SyncEntity::Member, entity_id, kind, op_fields.clone());
            let target = OpTarget {
                exists: true,
                creator: None,
                ..OpTarget::default()
            };
            assert_eq!(
                authorize_op(&operation, OWNER, &registry, &target),
                Err(OpRefusal::Invalid)
            );
        }
    }
}

#[test]
fn member_restore_and_owner_role_spot_checks() {
    let registry = registry();
    let existing = OpTarget {
        exists: true,
        creator: None,
        ..OpTarget::default()
    };
    // Clearing removed_at (or setting it to null) on the owner's row is harmless.
    let clear = op(
        SyncEntity::Member,
        &OWNER.to_string(),
        SyncOpKind::Upsert,
        fields(json!({"removed_at": null})),
    );
    assert_eq!(authorize_op(&clear, OWNER, &registry, &existing), Ok(()));
    let remove_a = op(
        SyncEntity::Member,
        &A.to_string(),
        SyncOpKind::Upsert,
        fields(json!({"removed_at": STAMP})),
    );
    assert_eq!(authorize_op(&remove_a, OWNER, &registry, &existing), Ok(()));
    assert_eq!(
        authorize_op(&remove_a, A, &registry, &existing),
        Err(OpRefusal::OwnerRequired)
    );
    let a_leaves = op(
        SyncEntity::Member,
        &A.to_string(),
        SyncOpKind::Upsert,
        fields(json!({"left_at": STAMP})),
    );
    assert_eq!(authorize_op(&a_leaves, A, &registry, &existing), Ok(()));
    assert_eq!(
        authorize_op(&a_leaves, OWNER, &registry, &existing),
        Err(OpRefusal::SelfRequired)
    );
    let create = op(
        SyncEntity::Member,
        &B.to_string(),
        SyncOpKind::Upsert,
        fields(json!({
            "name": "Bea", "role": "member", "added_at": STAMP,
            "sign_pub": b64url_encode(&key(3)), "box_pub": b64url_encode(&key(13)), "key_version": 1,
        })),
    );
    let new_row = OpTarget {
        exists: false,
        creator: None,
        ..OpTarget::default()
    };
    assert_eq!(authorize_op(&create, OWNER, &registry, &new_row), Ok(()));
    assert_eq!(
        authorize_op(&create, A, &registry, &new_row),
        Err(OpRefusal::OwnerRequired)
    );
}

// Batch signers ----------------------------------------------------------------------------------------------

#[test]
fn signer_key_refuses_unknown_ended_and_stale_signers() {
    let mut registry = registry();
    registry.members.get_mut(&B).expect("B").removed = true;
    let mut left = entry(LEFT, SpaceRole::Member, 4, 1);
    left.left = true;
    registry.members.insert(LEFT, left);
    assert_eq!(signer_key(&registry, OWNER, 1), Ok(key(1)));
    assert_eq!(signer_key(&registry, A, 1), Ok(key(2)));
    assert_eq!(signer_key(&registry, STRANGER, 1), Err(BatchRefusal::MemberUnknown));
    assert_eq!(signer_key(&registry, B, 1), Err(BatchRefusal::MemberRemoved));
    assert_eq!(signer_key(&registry, B, 2), Err(BatchRefusal::MemberRemoved));
    assert_eq!(signer_key(&registry, LEFT, 1), Err(BatchRefusal::MemberRemoved));
    assert_eq!(signer_key(&registry, A, 2), Err(BatchRefusal::KeyVersion));
    assert_eq!(signer_key(&registry, OWNER, 2), Err(BatchRefusal::KeyVersion));
}

#[test]
fn signer_key_before_genesis_uses_the_anchored_owner_key_at_version_one() {
    let mut registry = Registry {
        space_id: SPACE.into(),
        owner_user_id: OWNER,
        members: BTreeMap::new(),
        owner_keys: BTreeMap::from([(1, key(1)), (2, key(21))]),
    };
    assert_eq!(signer_key(&registry, OWNER, 1), Ok(key(1)));
    assert_eq!(signer_key(&registry, OWNER, 2), Err(BatchRefusal::KeyVersion));
    assert_eq!(signer_key(&registry, A, 1), Err(BatchRefusal::MemberUnknown));
    registry.owner_keys.clear();
    assert_eq!(signer_key(&registry, OWNER, 1), Err(BatchRefusal::MemberUnknown));
}

#[test]
fn check_signed_verifies_with_the_signers_registered_key() {
    let mut registry = registry();
    let message = b"bento/v1/space-sig batch";
    let good = fake_sign(&key(2), message);
    assert_eq!(check_signed(&registry, A, 1, message, &good, &FakeVerifier), Ok(()));
    let by_b = fake_sign(&key(3), message);
    assert_eq!(
        check_signed(&registry, A, 1, message, &by_b, &FakeVerifier),
        Err(BatchRefusal::Signature)
    );
    assert_eq!(
        check_signed(&registry, A, 1, b"other message", &good, &FakeVerifier),
        Err(BatchRefusal::Signature)
    );
    assert_eq!(
        check_signed(&registry, A, 2, message, &good, &FakeVerifier),
        Err(BatchRefusal::KeyVersion)
    );
    registry.members.get_mut(&A).expect("A").removed = true;
    assert_eq!(
        check_signed(&registry, A, 1, message, &good, &FakeVerifier),
        Err(BatchRefusal::MemberRemoved)
    );
    assert_eq!(
        check_signed(&registry, STRANGER, 1, message, &good, &FakeVerifier),
        Err(BatchRefusal::MemberUnknown)
    );
    let genesis = Registry {
        space_id: SPACE.into(),
        owner_user_id: OWNER,
        members: BTreeMap::new(),
        owner_keys: BTreeMap::from([(1, key(1))]),
    };
    let by_owner = fake_sign(&key(1), message);
    assert_eq!(
        check_signed(&genesis, OWNER, 1, message, &by_owner, &FakeVerifier),
        Ok(())
    );
    assert_eq!(
        check_signed(&genesis, OWNER, 1, message, &good, &FakeVerifier),
        Err(BatchRefusal::Signature)
    );
}

#[test]
fn accept_owner_key_follows_the_chain_rule_for_every_small_anchor() {
    let anchored_key = |version: i64| key(100 + version as u8);
    for mask in 0u32..8 {
        let anchored: BTreeMap<i64, Vec<u8>> = (1..=3)
            .filter(|version| mask & (1 << (version - 1)) != 0)
            .map(|version| (version, anchored_key(version)))
            .collect();
        let highest = anchored.keys().max().copied().unwrap_or(0);
        for version in 0..=5 {
            for candidate in [anchored_key(version), key(200)] {
                let expected = match anchored.get(&version) {
                    Some(known) => *known == candidate,
                    None => version == highest + 1,
                };
                assert_eq!(
                    accept_owner_key(&anchored, version, &candidate),
                    expected,
                    "anchored={:?} version={version} candidate={}",
                    anchored.keys().collect::<Vec<_>>(),
                    candidate[0]
                );
            }
        }
    }
}

// Keys messages ----------------------------------------------------------------------------------------------

const CURRENT: i64 = 2;
const SEALED: [u8; 48] = [7; 48];

fn grants(entries: &[(i64, i64)]) -> BTreeMap<i64, KeysGrant> {
    entries
        .iter()
        .map(|(user_id, key_version)| {
            (
                *user_id,
                KeysGrant {
                    key_version: *key_version,
                    sealed: SEALED.to_vec(),
                },
            )
        })
        .collect()
}

/// A re-key of `user_id` to `version` with new keys `key(sign_byte)` / `key(box_byte)` and a valid proof.
fn rekey(user_id: i64, version: i64, sign_byte: u8, box_byte: u8) -> Rekey {
    let (sign_pub, box_pub) = (key(sign_byte), key(box_byte));
    let proof = fake_sign(
        &sign_pub,
        &rekey_proof_message(SPACE, user_id, version, &sign_pub, &box_pub),
    );
    Rekey {
        key_version: version,
        sign_pub,
        box_pub,
        proof,
    }
}

#[derive(Clone)]
struct Draft {
    space_id: String,
    epoch: i64,
    sender: (i64, i64),
    signing_key: Vec<u8>,
    rekey: Option<Rekey>,
    removed: Vec<i64>,
    grants: BTreeMap<i64, KeysGrant>,
}

impl Draft {
    /// The owner's "Reparar acceso": new epoch, no re-key, a grant for everyone.
    fn owner() -> Self {
        Self {
            space_id: SPACE.into(),
            epoch: CURRENT + 1,
            sender: (OWNER, 1),
            signing_key: key(1),
            rekey: None,
            removed: Vec::new(),
            grants: grants(&[(OWNER, 1), (A, 1), (B, 1)]),
        }
    }

    /// A member that re-keys to version 2 (sign key 22, box key 32).
    fn member_a() -> Self {
        Self {
            sender: (A, 1),
            signing_key: key(2),
            rekey: Some(rekey(A, 2, 22, 32)),
            grants: grants(&[(OWNER, 1), (A, 2), (B, 1)]),
            ..Self::owner()
        }
    }

    fn signed_document(&self) -> Map<String, Value> {
        let mut document = SpaceKeysMessage::unsigned_document(
            &self.space_id,
            self.epoch,
            self.sender,
            self.rekey.as_ref(),
            &self.removed,
            &self.grants,
            &[7; 32],
        );
        let signature = fake_sign(&self.signing_key, &document_signing_message(&document));
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
        document
    }

    fn message(&self) -> SpaceKeysMessage {
        parse_keys(&self.signed_document())
    }
}

fn parse_keys(document: &Map<String, Value>) -> SpaceKeysMessage {
    let bytes = serde_json::to_vec(&Value::Object(document.clone())).expect("json");
    SpaceKeysMessage::parse(&bytes).expect("a well-formed keys message")
}

fn validate(message: &SpaceKeysMessage, registry: &Registry) -> Result<KeysEffect, KeysRefusal> {
    validate_keys_message(message, registry, CURRENT, false, &FakeVerifier)
}

#[test]
fn keys_message_parses_what_unsigned_document_writes() {
    let draft = Draft::member_a();
    let message = draft.message();
    assert_eq!(message.space_id, SPACE);
    assert_eq!(message.epoch, CURRENT + 1);
    assert_eq!((message.sender_user_id, message.sender_key_version), (A, 1));
    assert_eq!(message.rekey, draft.rekey);
    assert!(message.removed_user_ids.is_empty());
    assert_eq!(message.grants, draft.grants);
    assert_eq!(message.document, draft.signed_document());
}

#[test]
fn keys_message_parse_rejects_foreign_documents() {
    let base = Draft::owner().signed_document();
    let mut cases: Vec<Map<String, Value>> = Vec::new();
    for (field, value) in [
        ("bento", json!("space-header")),
        ("v", json!(2)),
        ("epoch", json!(0)),
        ("epoch", json!("3")),
        ("sender", json!({"user_id": 0, "key_version": 1})),
        ("sender", json!({"user_id": 1, "key_version": 0})),
        ("rekey", json!("yes")),
        ("removed_user_ids", json!(["7"])),
        ("grants", json!({"x": {"key_version": 1, "sealed": ""}})),
        ("grants", json!({"1": {"key_version": 1, "sealed": "!!"}})),
        ("grants", json!([])),
    ] {
        let mut document = base.clone();
        document.insert(field.into(), value);
        cases.push(document);
    }
    let mut no_grants = base.clone();
    no_grants.remove("grants");
    cases.push(no_grants);
    for document in cases {
        let bytes = serde_json::to_vec(&Value::Object(document.clone())).expect("json");
        assert!(SpaceKeysMessage::parse(&bytes).is_err(), "{document:?}");
    }
    assert!(SpaceKeysMessage::parse(b"not json").is_err());
    assert!(SpaceKeysMessage::parse(b"[1, 2]").is_err());
}

#[test]
fn valid_keys_messages_are_accepted() {
    let registry = registry();
    let effect = validate(&Draft::owner().message(), &registry).expect("owner repair");
    assert_eq!(
        effect,
        KeysEffect {
            epoch: CURRENT + 1,
            sender_user_id: OWNER,
            rekey: None,
            readmission: None,
            removed_user_ids: Vec::new(),
            grantees: BTreeMap::from([(OWNER, 1), (A, 1), (B, 1)]),
        }
    );
    let effect = validate(&Draft::member_a().message(), &registry).expect("member re-key");
    assert_eq!(effect.grantees, BTreeMap::from([(OWNER, 1), (A, 2), (B, 1)]));
    // A member that already left is not granted.
    let mut with_left = registry.clone();
    let mut left = entry(LEFT, SpaceRole::Member, 4, 1);
    left.left = true;
    with_left.members.insert(LEFT, left);
    assert!(validate(&Draft::owner().message(), &with_left).is_ok());
}

#[test]
fn the_owner_may_grant_people_this_registry_does_not_know_yet() {
    let base = registry();
    let with = |draft: Draft, entries: &[(i64, i64)]| Draft {
        grants: grants(entries),
        ..draft
    };
    // A member the owner just admitted, by a batch this device passed over.
    let everyone = [(OWNER, 1), (A, 1), (B, 1), (STRANGER, 1)];
    let effect = validate(&with(Draft::owner(), &everyone).message(), &base).expect("owner repair");
    assert_eq!(effect.grantees, BTreeMap::from([(OWNER, 1), (A, 1), (B, 1)]));
    // Every active member is still needed, at their key version, and nobody this message removes.
    let removing_b = Draft {
        removed: vec![B],
        ..Draft::owner()
    };
    for (draft, entries) in [
        (Draft::owner(), vec![(OWNER, 1), (A, 1), (STRANGER, 1)]),
        (Draft::owner(), vec![(OWNER, 1), (A, 2), (B, 1), (STRANGER, 1)]),
        (removing_b, everyone.to_vec()),
        // Only the owner admits people.
        (Draft::member_a(), vec![(OWNER, 1), (A, 2), (B, 1), (STRANGER, 1)]),
    ] {
        assert_eq!(
            validate(&with(draft, &entries).message(), &base),
            Err(KeysRefusal::Grants),
            "{entries:?}"
        );
    }
}

#[test]
fn keys_message_refusals() {
    let base = registry();
    let mut b_removed = registry();
    b_removed.members.get_mut(&B).expect("B").removed = true;
    let mut a_at_v2 = registry();
    a_at_v2.members.get_mut(&A).expect("A").key_version = 2;
    let mut anchored_v2 = registry();
    anchored_v2.owner_keys.insert(2, key(50));
    let mut with_left = registry();
    let mut left = entry(LEFT, SpaceRole::Member, 4, 1);
    left.left = true;
    with_left.members.insert(LEFT, left);

    let owner = Draft::owner();
    let member = Draft::member_a();
    let tampered = |edit: &dyn Fn(&mut Map<String, Value>)| {
        let mut document = owner.signed_document();
        edit(&mut document);
        parse_keys(&document)
    };
    let mut cases: Vec<(&str, SpaceKeysMessage, &Registry, bool, KeysRefusal)> = vec![
        ("edited", owner.message(), &base, true, KeysRefusal::Edited),
        (
            "wrong space",
            Draft {
                space_id: OTHER_SPACE.into(),
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Space,
        ),
        (
            "replayed epoch",
            Draft {
                epoch: CURRENT,
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Epoch,
        ),
        (
            "skipped epoch",
            Draft {
                epoch: CURRENT + 2,
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Epoch,
        ),
        (
            "old epoch",
            Draft {
                epoch: CURRENT - 1,
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Epoch,
        ),
        (
            "unknown sender",
            Draft {
                sender: (STRANGER, 1),
                signing_key: key(9),
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Sender,
        ),
        (
            "removed sender",
            Draft {
                sender: (B, 1),
                signing_key: key(3),
                rekey: Some(rekey(B, 2, 23, 33)),
                grants: grants(&[(OWNER, 1), (A, 1)]),
                ..owner.clone()
            }
            .message(),
            &b_removed,
            false,
            KeysRefusal::Sender,
        ),
        (
            "stale sender key version",
            member.message(),
            &a_at_v2,
            false,
            KeysRefusal::Sender,
        ),
        (
            "grant for a member who left",
            Draft {
                grants: grants(&[(OWNER, 1), (A, 2), (B, 1), (LEFT, 1)]),
                ..member.clone()
            }
            .message(),
            &with_left,
            false,
            KeysRefusal::Grants,
        ),
        (
            "signed by another key",
            Draft {
                signing_key: key(2),
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Signature,
        ),
        (
            "removal added after signing",
            tampered(&|document: &mut Map<String, Value>| {
                document.insert("removed_user_ids".into(), json!([B]));
            }),
            &base,
            false,
            KeysRefusal::Signature,
        ),
        (
            "grant changed after signing",
            tampered(&|document: &mut Map<String, Value>| {
                document["grants"]["2"]["sealed"] = json!(b64url_encode(&[8; 48]));
            }),
            &base,
            false,
            KeysRefusal::Signature,
        ),
        (
            "field added after signing",
            tampered(&|document: &mut Map<String, Value>| {
                document.insert("note".into(), json!("x"));
            }),
            &base,
            false,
            KeysRefusal::Signature,
        ),
        (
            "signature removed",
            tampered(&|document: &mut Map<String, Value>| {
                document.remove(SIG_FIELD);
            }),
            &base,
            false,
            KeysRefusal::Signature,
        ),
        (
            "member removes someone",
            Draft {
                removed: vec![B],
                grants: grants(&[(OWNER, 1), (A, 2)]),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Removal,
        ),
        (
            "owner removes itself",
            Draft {
                removed: vec![OWNER],
                grants: grants(&[(A, 1), (B, 1)]),
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Removal,
        ),
        (
            "removal of an unknown user",
            Draft {
                removed: vec![STRANGER],
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Removal,
        ),
        (
            "duplicate removal",
            Draft {
                removed: vec![B, B],
                grants: grants(&[(OWNER, 1), (A, 1)]),
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Removal,
        ),
        (
            "member without re-key",
            Draft {
                rekey: None,
                grants: grants(&[(OWNER, 1), (A, 1), (B, 1)]),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Rekey,
        ),
        (
            "re-key skips a version",
            Draft {
                rekey: Some(rekey(A, 3, 22, 32)),
                grants: grants(&[(OWNER, 1), (A, 3), (B, 1)]),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Rekey,
        ),
        (
            "re-key with a bad proof",
            Draft {
                rekey: Some(Rekey {
                    proof: fake_sign(&key(99), b"x"),
                    ..rekey(A, 2, 22, 32)
                }),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Rekey,
        ),
        (
            "re-key proof made for another user",
            Draft {
                rekey: Some(Rekey {
                    proof: rekey(B, 2, 22, 32).proof,
                    ..rekey(A, 2, 22, 32)
                }),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Rekey,
        ),
        (
            "re-key with a short key",
            Draft {
                rekey: Some({
                    let (sign_pub, box_pub) = (vec![22; 16], key(32));
                    let proof = fake_sign(&sign_pub, &rekey_proof_message(SPACE, A, 2, &sign_pub, &box_pub));
                    Rekey {
                        key_version: 2,
                        sign_pub,
                        box_pub,
                        proof,
                    }
                }),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Rekey,
        ),
        (
            "owner re-key conflicts with the anchor",
            Draft {
                rekey: Some(rekey(OWNER, 2, 21, 31)),
                grants: grants(&[(OWNER, 2), (A, 1), (B, 1)]),
                ..owner.clone()
            }
            .message(),
            &anchored_v2,
            false,
            KeysRefusal::Rekey,
        ),
        (
            "grant missing an active member",
            Draft {
                grants: grants(&[(OWNER, 1), (A, 1)]),
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Grants,
        ),
        (
            "grant for an already removed member",
            member.message(),
            &b_removed,
            false,
            KeysRefusal::Grants,
        ),
        (
            "grant for the member this message removes",
            Draft {
                removed: vec![B],
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Grants,
        ),
        (
            "grant for the sender's old key version",
            Draft {
                grants: grants(&[(OWNER, 1), (A, 1), (B, 1)]),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Grants,
        ),
        (
            "grant for a member's future key version",
            Draft {
                grants: grants(&[(OWNER, 1), (A, 1), (B, 2)]),
                ..owner.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Grants,
        ),
        (
            "extra grant for a non-member",
            Draft {
                grants: grants(&[(OWNER, 1), (A, 2), (B, 1), (STRANGER, 1)]),
                ..member.clone()
            }
            .message(),
            &base,
            false,
            KeysRefusal::Grants,
        ),
    ];
    let mut empty_sealed = owner.clone();
    empty_sealed.grants.get_mut(&A).expect("grant").sealed = Vec::new();
    cases.push((
        "empty sealed grant",
        empty_sealed.message(),
        &base,
        false,
        KeysRefusal::Grants,
    ));
    for (label, message, registry, edited, expected) in cases {
        assert_eq!(
            validate_keys_message(&message, registry, CURRENT, edited, &FakeVerifier),
            Err(expected),
            "{label}"
        );
    }
}

#[test]
fn owner_removal_is_applied() {
    let mut registry = registry();
    let message = Draft {
        removed: vec![B],
        grants: grants(&[(OWNER, 1), (A, 1)]),
        ..Draft::owner()
    }
    .message();
    let effect = validate(&message, &registry).expect("removal");
    assert_eq!(effect.removed_user_ids, vec![B]);
    assert_eq!(effect.grantees, BTreeMap::from([(OWNER, 1), (A, 1)]));
    apply_keys_effect(&mut registry, &effect);
    let removed = registry.member(B).expect("B");
    assert!(removed.removed && !removed.is_active());
    assert!(registry.member(A).expect("A").is_active());
    assert_eq!(
        registry
            .active_members()
            .map(|member| member.user_id)
            .collect::<Vec<_>>(),
        vec![OWNER, A]
    );
    assert_eq!(registry.owner_keys, BTreeMap::from([(1, key(1))]));
}

#[test]
fn member_rekey_is_applied() {
    let mut registry = registry();
    let effect = validate(&Draft::member_a().message(), &registry).expect("re-key");
    apply_keys_effect(&mut registry, &effect);
    let a = registry.member(A).expect("A");
    assert_eq!(
        (a.key_version, a.sign_pub.clone(), a.box_pub.clone()),
        (2, key(22), key(32))
    );
    assert_eq!(registry.owner_keys, BTreeMap::from([(1, key(1))]));
    // The next message of A must be signed with the new key at the new version.
    let next = Draft {
        epoch: CURRENT + 2,
        sender: (A, 2),
        signing_key: key(22),
        rekey: Some(rekey(A, 3, 24, 34)),
        grants: grants(&[(OWNER, 1), (A, 3), (B, 1)]),
        ..Draft::owner()
    };
    assert!(validate_keys_message(&next.message(), &registry, CURRENT + 1, false, &FakeVerifier).is_ok());
    let stale = Draft {
        sender: (A, 1),
        signing_key: key(2),
        ..next.clone()
    };
    assert_eq!(
        validate_keys_message(&stale.message(), &registry, CURRENT + 1, false, &FakeVerifier),
        Err(KeysRefusal::Sender)
    );
}

#[test]
fn owner_rekey_is_applied_and_anchored() {
    let mut registry = registry();
    let draft = Draft {
        rekey: Some(rekey(OWNER, 2, 21, 31)),
        grants: grants(&[(OWNER, 2), (A, 1), (B, 1)]),
        ..Draft::owner()
    };
    let effect = validate(&draft.message(), &registry).expect("owner re-key");
    apply_keys_effect(&mut registry, &effect);
    let owner = registry.member(OWNER).expect("owner");
    assert_eq!(
        (owner.key_version, owner.sign_pub.clone(), owner.box_pub.clone()),
        (2, key(21), key(31))
    );
    assert_eq!(registry.owner_keys, BTreeMap::from([(1, key(1)), (2, key(21))]));
    assert_eq!(registry.trusted_owner_key(), Some((2, key(21).as_slice())));

    // During a replay the anchor may already list the next owner key: the same key is accepted.
    let mut anchored = self::registry();
    anchored.owner_keys.insert(2, key(21));
    assert!(validate(&draft.message(), &anchored).is_ok());
}

#[test]
fn an_applied_keys_message_is_not_accepted_again() {
    let mut registry = registry();
    let message = Draft::owner().message();
    let effect = validate(&message, &registry).expect("first time");
    apply_keys_effect(&mut registry, &effect);
    let current = effect.epoch;
    assert_eq!(
        validate_keys_message(&message, &registry, current, false, &FakeVerifier),
        Err(KeysRefusal::Epoch)
    );
}

#[test]
fn only_the_next_epoch_is_accepted() {
    let registry = registry();
    let current = 3;
    for epoch in (current - 2)..=(current + 3) {
        let message = Draft {
            epoch,
            ..Draft::owner()
        }
        .message();
        let result = validate_keys_message(&message, &registry, current, false, &FakeVerifier);
        if epoch == current + 1 {
            assert!(result.is_ok(), "epoch {epoch}: {result:?}");
        } else {
            assert_eq!(result, Err(KeysRefusal::Epoch), "epoch {epoch}");
        }
    }
}

// Space header -----------------------------------------------------------------------------------------------

const LAYOUT: (i64, i64) = (-1001, -1002);
const CREATED_AT: &str = "2026-12-01T10:00:00.000000Z";

fn pointer() -> SpaceSnapshotPointer {
    SpaceSnapshotPointer {
        message_id: 123,
        covers_through_message_id: 456,
        created_at: Utc.with_ymd_and_hms(2026, 12, 2, 8, 30, 0).single().expect("date"),
        sha256: b64url_encode(&[5; 32]),
        epoch: 2,
    }
}

fn header_with(space_id: &str, layout: (i64, i64), owner: (i64, i64), signing_key: &[u8]) -> SpaceHeader {
    let pointer = pointer();
    let mut document = SpaceHeader::unsigned_document(space_id, CREATED_AT, layout, owner, Some(&pointer));
    let signature = fake_sign(signing_key, &document_signing_message(&document));
    document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
    SpaceHeader::parse(&serde_json::to_string(&Value::Object(document)).expect("json")).expect("header")
}

fn header() -> SpaceHeader {
    header_with(SPACE, LAYOUT, (OWNER, 1), &key(1))
}

fn accept(header: &SpaceHeader, registry: &Registry, edited: bool) -> bool {
    accept_space_header(header, registry, LAYOUT, edited, &FakeVerifier)
}

#[test]
fn space_header_round_trips() {
    let header = header();
    assert_eq!(header.space_id, SPACE);
    assert_eq!(header.created_at, CREATED_AT);
    assert_eq!((header.files_channel_id, header.sync_channel_id), LAYOUT);
    assert_eq!((header.owner_user_id, header.owner_key_version), (OWNER, 1));
    assert_eq!(header.snapshot, Some(pointer()));
    assert!(header.document.contains_key(SIG_FIELD));

    let document = SpaceHeader::unsigned_document(SPACE, CREATED_AT, LAYOUT, (OWNER, 1), None);
    let parsed = SpaceHeader::parse(&serde_json::to_string(&Value::Object(document)).expect("json")).expect("header");
    assert_eq!(parsed.snapshot, None);

    let mut keys_kind = SpaceHeader::unsigned_document(SPACE, CREATED_AT, LAYOUT, (OWNER, 1), None);
    keys_kind.insert("bento".into(), json!(KEYS_DOCUMENT_KIND));
    assert!(SpaceHeader::parse(&serde_json::to_string(&Value::Object(keys_kind)).expect("json")).is_err());
    let mut bad_pointer = SpaceHeader::unsigned_document(SPACE, CREATED_AT, LAYOUT, (OWNER, 1), None);
    bad_pointer.insert("snapshot".into(), json!({"message_id": 1}));
    assert!(SpaceHeader::parse(&serde_json::to_string(&Value::Object(bad_pointer)).expect("json")).is_err());
    assert!(SpaceHeader::parse("not json").is_err());
}

#[test]
fn space_header_acceptance() {
    let registry = registry();
    assert!(accept(&header(), &registry, false));
    assert!(!accept(&header(), &registry, true), "edited");
    assert!(
        !accept(&header_with(OTHER_SPACE, LAYOUT, (OWNER, 1), &key(1)), &registry, false),
        "other space"
    );
    assert!(
        !accept(
            &header_with(SPACE, (LAYOUT.0, -9), (OWNER, 1), &key(1)),
            &registry,
            false
        ),
        "other layout"
    );
    assert!(
        !accept(&header_with(SPACE, LAYOUT, (A, 1), &key(2)), &registry, false),
        "other owner user"
    );
    assert!(
        !accept(&header_with(SPACE, LAYOUT, (A, 1), &key(1)), &registry, false),
        "other owner, owner key"
    );
    assert!(
        !accept(&header_with(SPACE, LAYOUT, (OWNER, 1), &key(2)), &registry, false),
        "bad signature"
    );
    assert!(
        !accept_space_header(&header(), &registry, (LAYOUT.1, LAYOUT.0), false, &FakeVerifier),
        "swapped layout"
    );

    // The owner row moved to key version 2: a header still naming version 1 is not trusted, whatever key signed it.
    let mut rekeyed = registry.clone();
    let owner = rekeyed.members.get_mut(&OWNER).expect("owner");
    owner.key_version = 2;
    owner.sign_pub = key(21);
    rekeyed.owner_keys.insert(2, key(21));
    assert!(!accept(&header(), &rekeyed, false));
    assert!(!accept(
        &header_with(SPACE, LAYOUT, (OWNER, 1), &key(21)),
        &rekeyed,
        false
    ));
    assert!(accept(
        &header_with(SPACE, LAYOUT, (OWNER, 2), &key(21)),
        &rekeyed,
        false
    ));
}

#[test]
fn space_header_before_the_owner_row_uses_the_highest_anchored_key() {
    let mut registry = Registry {
        space_id: SPACE.into(),
        owner_user_id: OWNER,
        members: BTreeMap::new(),
        owner_keys: BTreeMap::from([(1, key(1))]),
    };
    assert!(accept(&header(), &registry, false));
    registry.owner_keys.insert(2, key(21));
    assert!(!accept(&header(), &registry, false));
    assert!(accept(
        &header_with(SPACE, LAYOUT, (OWNER, 2), &key(21)),
        &registry,
        false
    ));
    registry.owner_keys.clear();
    assert!(!accept(&header(), &registry, false), "nothing trusted");
}

// Attribution ------------------------------------------------------------------------------------------------

#[test]
fn attribution_is_derived_from_the_signer() {
    let signer = A;
    let mut cases = 0;
    for entity in SyncEntity::ALL.iter().copied() {
        let attributed = matches!(entity.as_str(), "folder" | "asset" | "album");
        assert_eq!(is_attributed(entity), attributed, "{entity}");
        for kind in [SyncOpKind::Upsert, SyncOpKind::Purge] {
            // deleted_at: Some(true) set, Some(false) null, None absent. Purges carry no fields.
            let deleted_choices: &[Option<bool>] = if kind == SyncOpKind::Upsert {
                &[Some(true), Some(false), None]
            } else {
                &[None]
            };
            for &deleted_at in deleted_choices {
                let mut op_fields = Map::new();
                match deleted_at {
                    Some(true) => {
                        op_fields.insert("deleted_at".into(), json!(STAMP));
                    }
                    Some(false) => {
                        op_fields.insert("deleted_at".into(), Value::Null);
                    }
                    None => {}
                }
                let operation = op(entity, "ent_1", kind, op_fields);
                for created in [true, false] {
                    for applied in [true, false] {
                        // An op without `deleted_at` cannot have had it applied.
                        if applied && deleted_at.is_none() {
                            continue;
                        }
                        let expected = if attributed && kind == SyncOpKind::Upsert {
                            Attribution {
                                added_by: created.then_some(signer),
                                deleted_by: applied.then(|| (deleted_at == Some(true)).then_some(signer)),
                            }
                        } else {
                            Attribution::default()
                        };
                        assert_eq!(
                            attribution(&operation, signer, created, applied),
                            expected,
                            "{entity} {kind} deleted_at={deleted_at:?} created={created} applied={applied}"
                        );
                        cases += 1;
                    }
                }
            }
        }
    }
    assert!(cases > 0);
    assert_eq!(ADDED_BY_COLUMN, "added_by_user_id");
    assert_eq!(DELETED_BY_COLUMN, "deleted_by_user_id");
}

#[test]
fn only_the_owner_or_the_assets_creator_rewrites_its_content() {
    let registry = registry();
    for (entity, content) in [
        (SyncEntity::Blob, json!({"asset_id": "ast_b"})),
        (SyncEntity::Blob, json!({"parts": []})),
        (SyncEntity::Thumbnail, json!({"blob_id": "blb_b"})),
        (SyncEntity::Asset, json!({"sha256": "0"})),
    ] {
        let repoint = op(entity, "blb_1", SyncOpKind::Upsert, fields(content));
        // It is content of an asset A created: B may not re-point, empty or replace it.
        let of_a = OpTarget {
            rewrites_content_of: Some(Some(A)),
            ..OpTarget::default()
        };
        assert_eq!(authorize_op(&repoint, B, &registry, &of_a), Err(OpRefusal::Immutable));
        assert_eq!(authorize_op(&repoint, A, &registry, &of_a), Ok(()));
        assert_eq!(authorize_op(&repoint, OWNER, &registry, &of_a), Ok(()));
        let unknown = OpTarget {
            rewrites_content_of: Some(None),
            ..OpTarget::default()
        };
        assert_eq!(
            authorize_op(&repoint, A, &registry, &unknown),
            Err(OpRefusal::Immutable)
        );
        assert_eq!(authorize_op(&repoint, OWNER, &registry, &unknown), Ok(()));
        // Nothing rewritten (a new row, or none of the asset's content fields): any member may upsert.
        assert_eq!(authorize_op(&repoint, B, &registry, &OpTarget::default()), Ok(()));
    }
}

#[test]
fn keys_messages_commit_to_their_key() {
    let mut document = Draft::owner().signed_document();
    let message = parse_keys(&document);
    assert_eq!(message.commitment, vec![7; 32]);
    let key = vec![5_u8; 32];
    let epoch = message.epoch;
    let commitment = crate::space_crypto::key_commitment(SPACE, epoch, &key);
    let keys = BTreeMap::from([(epoch, key.clone()), (epoch - 1, vec![1; 32])]);
    assert_eq!(committed_key(SPACE, epoch, &commitment, &keys), Some(key.as_slice()));
    // A grant that opens to another key (or lacks the epoch) is not the committed one.
    let wrong = BTreeMap::from([(epoch, vec![6_u8; 32])]);
    assert_eq!(committed_key(SPACE, epoch, &commitment, &wrong), None);
    assert_eq!(committed_key(SPACE, epoch, &commitment, &BTreeMap::new()), None);
    assert_eq!(committed_key(OTHER_SPACE, epoch, &commitment, &keys), None);
    // The commitment is bound to the space and epoch.
    assert_ne!(
        crate::space_crypto::key_commitment(SPACE, 2, &key),
        crate::space_crypto::key_commitment(OTHER_SPACE, 2, &key)
    );
    assert_ne!(
        crate::space_crypto::key_commitment(SPACE, 2, &key),
        crate::space_crypto::key_commitment(SPACE, 3, &key)
    );
    // Without a commitment (or a short one) the document is not a keys message.
    document.remove("commitment");
    let bytes = serde_json::to_vec(&Value::Object(document.clone())).unwrap();
    assert!(SpaceKeysMessage::parse(&bytes).is_err());
    document.insert("commitment".into(), Value::from(b64url_encode(&[1; 8])));
    let bytes = serde_json::to_vec(&Value::Object(document)).unwrap();
    assert!(SpaceKeysMessage::parse(&bytes).is_err());
}

// Readmission ------------------------------------------------------------------------------------------------

/// `draft` with new keys for `user_id`, signed by whoever signs the draft.
fn readmitting(draft: &Draft, readmission: &Readmission) -> SpaceKeysMessage {
    let mut document = draft.signed_document();
    document.remove(SIG_FIELD);
    document.insert(READMIT_FIELD.into(), readmission.to_json());
    let signature = fake_sign(&draft.signing_key, &document_signing_message(&document));
    document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
    parse_keys(&document)
}

fn new_keys_of(user_id: i64) -> Readmission {
    Readmission {
        user_id,
        key_version: 2,
        sign_pub: key(22),
        box_pub: key(32),
    }
}

#[test]
fn the_owner_gives_a_member_who_lost_their_keys_new_ones() {
    let mut registry = registry();
    let draft = Draft {
        grants: grants(&[(OWNER, 1), (A, 2), (B, 1)]),
        ..Draft::owner()
    };
    let message = readmitting(&draft, &new_keys_of(A));
    assert_eq!(message.readmission, Some(new_keys_of(A)));
    let effect = validate(&message, &registry).expect("a readmission");
    assert_eq!(effect.grantees, BTreeMap::from([(OWNER, 1), (A, 2), (B, 1)]));
    apply_keys_effect(&mut registry, &effect);
    let a = registry.member(A).expect("A");
    assert_eq!(
        (a.key_version, a.sign_pub.clone(), a.box_pub.clone()),
        (2, key(22), key(32))
    );
    // What the lost keys sign from here on is nobody's.
    let old = Draft {
        epoch: CURRENT + 2,
        ..Draft::member_a()
    };
    assert_eq!(
        validate_keys_message(&old.message(), &registry, CURRENT + 1, false, &FakeVerifier),
        Err(KeysRefusal::Sender)
    );
    // The grant for the old keys does not do.
    let old_grant = readmitting(&Draft::owner(), &new_keys_of(A));
    assert_eq!(validate(&old_grant, &self::registry()), Err(KeysRefusal::Grants));
}

#[test]
fn nobody_else_replaces_a_members_keys_and_nobody_comes_back_this_way() {
    let base = registry();
    let mut a_removed = registry();
    a_removed.members.get_mut(&A).expect("A").removed = true;
    let mut a_left = registry();
    a_left.members.get_mut(&A).expect("A").left = true;
    let owner = Draft {
        grants: grants(&[(OWNER, 1), (A, 2), (B, 1)]),
        ..Draft::owner()
    };
    let without_a = Draft {
        grants: grants(&[(OWNER, 1), (B, 1)]),
        ..Draft::owner()
    };
    let skipping = Readmission {
        key_version: 3,
        ..new_keys_of(A)
    };
    let short = Readmission {
        box_pub: vec![1; 8],
        ..new_keys_of(A)
    };
    let cases = [
        ("another member", Draft::member_a(), new_keys_of(B), &base),
        ("the owner's own", owner.clone(), new_keys_of(OWNER), &base),
        ("a stranger", owner.clone(), new_keys_of(STRANGER), &base),
        ("removed", without_a.clone(), new_keys_of(A), &a_removed),
        ("left", without_a.clone(), new_keys_of(A), &a_left),
        (
            "removed by the same message",
            Draft {
                removed: vec![A],
                ..without_a
            },
            new_keys_of(A),
            &base,
        ),
        ("not the next version", owner.clone(), skipping, &base),
        ("no key", owner, short, &base),
    ];
    for (label, draft, readmission, registry) in cases {
        assert_eq!(
            validate(&readmitting(&draft, &readmission), registry),
            Err(KeysRefusal::Readmission),
            "{label}"
        );
    }
}
