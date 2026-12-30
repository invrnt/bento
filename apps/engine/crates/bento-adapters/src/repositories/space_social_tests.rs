use bento_domain::space_social::comment_id;
use bento_domain::sync::Hlc;

use super::*;
use crate::db::test_support::migrated_database;

const SPACE: &str = "spc_a";
const OWNER: i64 = 1;
const ANA: i64 = 7;
const CARLOS: i64 = 8;

fn signer(user_id: i64) -> SocialSigner {
    SocialSigner {
        user_id,
        owner_user_id: OWNER,
    }
}

fn hlc(ms: i64) -> String {
    Hlc::new(ms, 0, "dev_a").unwrap().format()
}

fn like(on: bool, ms: i64) -> SocialOp {
    SocialOp::Like {
        asset_id: "ast_1".into(),
        on,
        hlc: hlc(ms),
    }
}

fn cid() -> String {
    comment_id(&[3u8; 16])
}

fn comment(text: &str, ms: i64) -> SocialOp {
    SocialOp::Comment {
        comment_id: cid(),
        asset_id: "ast_1".into(),
        text: text.into(),
        hlc: hlc(ms),
    }
}

fn edit(text: &str, ms: i64) -> SocialOp {
    SocialOp::CommentEdit {
        comment_id: cid(),
        text: text.into(),
        hlc: hlc(ms),
    }
}

fn delete(ms: i64) -> SocialOp {
    SocialOp::CommentDelete {
        comment_id: cid(),
        hlc: hlc(ms),
    }
}

async fn apply(social: &SQLiteSpaceSocial, user_id: i64, message_id: i64, ops: &[SocialOp]) -> SocialApplied {
    social.apply(SPACE, signer(user_id), message_id, ops).await.unwrap()
}

async fn text(social: &SQLiteSpaceSocial) -> Option<String> {
    social.comment(SPACE, &cid()).await.unwrap().unwrap().text
}

#[tokio::test]
async fn likes_are_per_person_and_the_later_clock_wins_in_any_order() {
    let (_dir, db) = migrated_database();
    let social = SQLiteSpaceSocial::new(db);
    apply(&social, ANA, 10, &[like(true, 1)]).await;
    apply(&social, CARLOS, 11, &[like(true, 1)]).await;
    assert_eq!(social.likes(SPACE, "ast_1").await.unwrap(), vec![ANA, CARLOS]);
    // Two devices of Ana: the unlike has the later clock, whichever arrives first.
    apply(&social, ANA, 13, &[like(false, 3)]).await;
    let late = apply(&social, ANA, 12, &[like(true, 2)]).await;
    assert_eq!(late.applied, 0);
    assert_eq!(social.likes(SPACE, "ast_1").await.unwrap(), vec![CARLOS]);
}

#[tokio::test]
async fn only_the_author_edits_and_a_delete_wins_over_any_edit() {
    let (_dir, db) = migrated_database();
    let social = SQLiteSpaceSocial::new(db);
    apply(&social, ANA, 10, &[comment("hola", 1)]).await;
    let refused = apply(&social, CARLOS, 11, &[edit("ya no", 5)]).await;
    assert_eq!(refused.refused, 1);
    let refused = apply(&social, OWNER, 11, &[edit("ya no", 5)]).await;
    assert_eq!(refused.refused, 1);
    apply(&social, ANA, 12, &[edit("hola a todos", 3)]).await;
    // An older edit from another device of Ana changes nothing.
    apply(&social, ANA, 13, &[edit("hola!", 2)]).await;
    assert_eq!(text(&social).await.as_deref(), Some("hola a todos"));
    // Deleted with an older clock than a later edit: still deleted.
    apply(&social, ANA, 14, &[delete(4)]).await;
    apply(&social, ANA, 15, &[edit("volví", 9)]).await;
    let deleted = social.comment(SPACE, &cid()).await.unwrap().unwrap();
    assert_eq!(deleted.text, None);
    assert_eq!(deleted.deleted_by_user_id, Some(ANA));
}

#[tokio::test]
async fn the_organizer_may_delete_and_other_members_may_not() {
    let (_dir, db) = migrated_database();
    let social = SQLiteSpaceSocial::new(db);
    apply(&social, ANA, 10, &[comment("hola", 1)]).await;
    assert_eq!(apply(&social, CARLOS, 11, &[delete(2)]).await.refused, 1);
    assert_eq!(text(&social).await.as_deref(), Some("hola"));
    assert_eq!(apply(&social, OWNER, 12, &[delete(2)]).await.applied, 1);
    let deleted = social.comment(SPACE, &cid()).await.unwrap().unwrap();
    assert_eq!(deleted.deleted_by_user_id, Some(OWNER));
}

#[tokio::test]
async fn a_comment_id_belongs_to_whoever_created_it_first() {
    let (_dir, db) = migrated_database();
    let social = SQLiteSpaceSocial::new(db);
    apply(&social, ANA, 10, &[comment("hola", 1)]).await;
    assert_eq!(apply(&social, CARLOS, 11, &[comment("mío", 1)]).await.refused, 1);
    // The same document read again (a catch-up after an update) changes nothing.
    assert_eq!(
        apply(&social, ANA, 10, &[comment("hola", 1)]).await,
        SocialApplied::default()
    );
    let kept = social.comment(SPACE, &cid()).await.unwrap().unwrap();
    assert_eq!((kept.author_user_id, kept.text.as_deref()), (ANA, Some("hola")));
}

#[tokio::test]
async fn edits_and_deletes_of_an_unknown_comment_are_refused() {
    let (_dir, db) = migrated_database();
    let social = SQLiteSpaceSocial::new(db);
    let result = apply(&social, ANA, 10, &[edit("x", 1), delete(2)]).await;
    assert_eq!(result.refused, 2);
}

#[tokio::test]
async fn local_ops_wait_in_the_outbox_and_take_their_message_when_met_in_the_channel() {
    let (_dir, db) = migrated_database();
    let social = SQLiteSpaceSocial::new(db);
    let other = SocialOp::Comment {
        comment_id: comment_id(&[4u8; 16]),
        asset_id: "ast_1".into(),
        text: "primero".into(),
        hlc: hlc(1),
    };
    apply(&social, CARLOS, 20, std::slice::from_ref(&other)).await;
    assert!(
        social
            .record_local(SPACE, signer(ANA), &comment("hola", 2))
            .await
            .unwrap()
    );
    assert!(social.record_local(SPACE, signer(ANA), &like(true, 3)).await.unwrap());
    assert!(
        !social
            .record_local(
                SPACE,
                signer(ANA),
                &SocialOp::CommentDelete {
                    comment_id: comment_id(&[4u8; 16]),
                    hlc: hlc(4),
                }
            )
            .await
            .unwrap()
    );
    let pending = social.pending(SPACE, 10).await.unwrap();
    assert_eq!(
        pending.iter().map(|(_, op)| op.clone()).collect::<Vec<_>>(),
        vec![comment("hola", 2), like(true, 3)]
    );
    // Unposted comments come last.
    let order: Vec<Option<i64>> = social
        .comments(SPACE, "ast_1")
        .await
        .unwrap()
        .iter()
        .map(|comment| comment.message_id)
        .collect();
    assert_eq!(order, vec![Some(20), None]);
    let seqs: Vec<i64> = pending.iter().map(|(seq, _)| *seq).collect();
    social.remove_pending(&seqs).await.unwrap();
    assert!(social.pending(SPACE, 10).await.unwrap().is_empty());
    apply(&social, ANA, 21, &[comment("hola", 2), like(true, 3)]).await;
    let comments = social.comments(SPACE, "ast_1").await.unwrap();
    assert_eq!(comments[1].message_id, Some(21));
    assert_eq!(social.likes(SPACE, "ast_1").await.unwrap(), vec![ANA]);
}

#[tokio::test]
async fn the_owner_summary_carries_posted_rows_and_merges_by_the_same_rules() {
    let (_dir, owner_db) = migrated_database();
    let owner = SQLiteSpaceSocial::new(owner_db);
    apply(&owner, ANA, 10, &[comment("hola", 1), like(true, 1)]).await;
    apply(&owner, ANA, 11, &[edit("hola a todos", 2)]).await;
    let other = SocialOp::Comment {
        comment_id: comment_id(&[4u8; 16]),
        asset_id: "ast_1".into(),
        text: "borrado".into(),
        hlc: hlc(3),
    };
    apply(&owner, CARLOS, 12, std::slice::from_ref(&other)).await;
    apply(
        &owner,
        OWNER,
        13,
        &[SocialOp::CommentDelete {
            comment_id: comment_id(&[4u8; 16]),
            hlc: hlc(4),
        }],
    )
    .await;
    // Not posted yet: not in the summary.
    owner.record_local(SPACE, signer(OWNER), &like(true, 5)).await.unwrap();
    let summary = owner.export(SPACE).await.unwrap();
    assert_eq!(summary["likes"].as_array().unwrap().len(), 1);
    assert_eq!(summary["comments"].as_array().unwrap().len(), 2);

    let (_dir, reader_db) = migrated_database();
    let reader = SQLiteSpaceSocial::new(reader_db);
    // The reader already met the comment before its edit, and an older like of Ana.
    apply(&reader, ANA, 10, &[comment("hola", 1)]).await;
    assert_eq!(reader.import(SPACE, &summary).await.unwrap(), 3);
    assert_eq!(text(&reader).await.as_deref(), Some("hola a todos"));
    assert_eq!(reader.likes(SPACE, "ast_1").await.unwrap(), vec![ANA]);
    let deleted = reader.comment(SPACE, &comment_id(&[4u8; 16])).await.unwrap().unwrap();
    assert_eq!((deleted.text, deleted.deleted_by_user_id), (None, Some(OWNER)));
    // Taking it again changes nothing; damaged items are dropped alone.
    assert_eq!(reader.import(SPACE, &summary).await.unwrap(), 0);
    let damaged = serde_json::json!({"likes": [{"asset_id": "../x"}], "comments": [{"id": "nope"}]});
    assert_eq!(reader.import(SPACE, &damaged).await.unwrap(), 0);
}
