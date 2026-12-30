//! Likes and comments in a shared space, on whole devices over one fake Telegram cloud (design
//! `space-reactions-comments.md`): `.bsoc` documents, who may change what, simultaneous changes, and a device that
//! reads them for the first time after an update.

mod spaces_lifecycle_support;
mod spaces_support;
mod sync_support;

use bento_domain::space_social::{SocialOp, comment_id};
use bento_domain::sync::{Hlc, SyncMessageKind};
use bento_domain::sync_state::{SKIPPED_OPS, SPACE_SOCIAL_CURSOR};
use bento_ports::space_social::{SocialSigner, SpaceSocialPort};
use spaces_lifecycle_support::*;
use spaces_support::{ANA, BETO, CARLOS};

const PHOTO: &str = "ast_playa";

fn signer(device: &Device, owner: &Device) -> SocialSigner {
    SocialSigner {
        user_id: device.user_id,
        owner_user_id: owner.user_id,
    }
}

fn hlc(device: &Device) -> String {
    device.clock.tick();
    Hlc::new(device.clock.now_ms(), 0, device.device_id()).unwrap().format()
}

async fn record(device: &Device, owner: &Device, space_id: &str, op: SocialOp) -> bool {
    device
        .shared
        .social
        .record_local(space_id, signer(device, owner), &op)
        .await
        .unwrap()
}

async fn texts(device: &Device, space_id: &str) -> Vec<Option<String>> {
    let comments = device.shared.social.comments(space_id, PHOTO).await.unwrap();
    comments.into_iter().map(|comment| comment.text).collect()
}

async fn likes(device: &Device, space_id: &str) -> Vec<i64> {
    device.shared.social.likes(space_id, PHOTO).await.unwrap()
}

async fn social_documents(device: &Device, space_id: &str) -> usize {
    let layout = device.context(space_id).await.layout;
    let refs = device
        .runtime
        .transport
        .list_sync_messages(&layout, 0, 1_000)
        .await
        .unwrap();
    refs.iter()
        .filter(|message| message.kind == SyncMessageKind::Social)
        .count()
}

async fn family(world: &World) -> (Device, Device, Device, String) {
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let beto = world.person("beto", BETO).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    admit(&ana, &beto, &space).await;
    ana.add_asset(&space, PHOTO).await;
    settle(&[&ana, &carlos, &beto]).await;
    assert!(carlos.has_asset(PHOTO) && beto.has_asset(PHOTO));
    (ana, carlos, beto, space)
}

#[tokio::test]
async fn likes_and_comments_reach_everyone_in_channel_order() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, carlos, beto, space) = family(&world).await;
    let first = comment_id(&[1u8; 16]);
    let second = comment_id(&[2u8; 16]);

    let liked = SocialOp::Like {
        asset_id: PHOTO.into(),
        on: true,
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, liked).await);
    let comment = SocialOp::Comment {
        comment_id: first.clone(),
        asset_id: PHOTO.into(),
        text: "¡Qué linda playa!".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, comment).await);
    settle(&[&ana, &carlos, &beto]).await;
    let answer = SocialOp::Comment {
        comment_id: second.clone(),
        asset_id: PHOTO.into(),
        text: "Fue en enero".into(),
        hlc: hlc(&beto),
    };
    assert!(record(&beto, &ana, &space, answer).await);
    settle(&[&ana, &carlos, &beto]).await;

    for device in [&ana, &carlos, &beto] {
        assert_eq!(likes(device, &space).await, vec![CARLOS], "{}", device.name);
        assert_eq!(
            texts(device, &space).await,
            vec![Some("¡Qué linda playa!".into()), Some("Fue en enero".into())],
            "{}",
            device.name
        );
        let comments = device.shared.social.comments(&space, PHOTO).await.unwrap();
        assert!(
            comments.iter().all(|comment| comment.message_id.is_some()),
            "{}",
            device.name
        );
        assert_eq!(comments[0].author_user_id, CARLOS);
        assert!(device.shared.social.pending(&space, 10).await.unwrap().is_empty());
    }
    // Their own documents, nothing in the batches: the two with ops, and one from each person saying they read them.
    assert_eq!(social_documents(&ana, &space).await, 2 + 3);
    let mut everyone = vec![ANA, CARLOS, BETO];
    everyone.sort_unstable();
    for device in [&ana, &carlos, &beto] {
        assert_eq!(
            device.engine(&space).social_readers().await.unwrap(),
            everyone,
            "{}",
            device.name
        );
    }
}

#[tokio::test]
async fn the_organizer_deletes_others_may_not_and_a_delete_wins_over_an_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, carlos, beto, space) = family(&world).await;
    let id = comment_id(&[3u8; 16]);
    let comment = SocialOp::Comment {
        comment_id: id.clone(),
        asset_id: PHOTO.into(),
        text: "hola".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, comment).await);
    settle(&[&ana, &carlos, &beto]).await;

    // Beto is neither its author nor the organizer: his device refuses, and so would everyone else's.
    let by_beto = SocialOp::CommentDelete {
        comment_id: id.clone(),
        hlc: hlc(&beto),
    };
    assert!(!record(&beto, &ana, &space, by_beto).await);

    // Carlos edits while Ana, apart, deletes it: whatever the order, it ends deleted for everyone.
    let edit = SocialOp::CommentEdit {
        comment_id: id.clone(),
        text: "hola a todos".into(),
        hlc: hlc(&carlos),
    };
    let delete = SocialOp::CommentDelete {
        comment_id: id.clone(),
        hlc: hlc(&ana),
    };
    assert!(record(&ana, &ana, &space, delete).await);
    assert!(record(&carlos, &ana, &space, edit).await);
    settle(&[&carlos, &ana, &beto]).await;
    for device in [&ana, &carlos, &beto] {
        let comment = device.shared.social.comment(&space, &id).await.unwrap().unwrap();
        assert_eq!(comment.text, None, "{}", device.name);
        assert_eq!(comment.deleted_by_user_id, Some(ANA), "{}", device.name);
    }
}

#[tokio::test]
async fn a_device_that_never_read_them_catches_up_from_the_first_message() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, carlos, beto, space) = family(&world).await;
    let comment = SocialOp::Comment {
        comment_id: comment_id(&[4u8; 16]),
        asset_id: PHOTO.into(),
        text: "¡Hermosa!".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, comment).await);
    settle(&[&ana, &carlos, &beto]).await;
    // Ana adds more after it, so her cursor is well past the comment.
    ana.add_asset(&space, "ast_otra").await;
    settle(&[&ana, &carlos, &beto]).await;
    assert!(beto.state_value(&space, SPACE_SOCIAL_CURSOR).await.is_some());

    // Beto ran a version that did not know `.bsoc`: no rows, no social cursor, a pull cursor at the head.
    beto.db
        .with_conn(|conn| {
            conn.execute_batch("DELETE FROM space_comments; DELETE FROM space_likes;")?;
            Ok(())
        })
        .unwrap();
    beto.state(&space).delete_value(SPACE_SOCIAL_CURSOR).await.unwrap();
    assert!(texts(&beto, &space).await.is_empty());

    beto.cycle().await;
    assert_eq!(texts(&beto, &space).await, vec![Some("¡Hermosa!".into())]);
    assert!(beto.state_value(&space, SPACE_SOCIAL_CURSOR).await.is_some());
    assert_eq!(beto.state_value(&space, SKIPPED_OPS).await, None);
}

#[tokio::test]
async fn a_forged_edit_of_someone_elses_comment_is_refused_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, carlos, beto, space) = family(&world).await;
    let id = comment_id(&[5u8; 16]);
    let comment = SocialOp::Comment {
        comment_id: id.clone(),
        asset_id: PHOTO.into(),
        text: "original".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, comment).await);
    settle(&[&ana, &carlos, &beto]).await;
    // A modified Bento on Beto's side writes the edit into its outbox anyway, skipping its own check.
    let forged = SocialOp::CommentEdit {
        comment_id: id.clone(),
        text: "falso".into(),
        hlc: hlc(&beto),
    };
    beto.db
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO space_social_outbox (space_id, op, created_at) VALUES (?, ?, '2026-01-01')",
                [space_of(conn), forged.to_json().to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    settle(&[&beto, &ana, &carlos]).await;
    for device in [&ana, &carlos] {
        assert_eq!(
            texts(device, &space).await,
            vec![Some("original".into())],
            "{}",
            device.name
        );
        let refused: i64 = device
            .state_value(&space, SKIPPED_OPS)
            .await
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        assert!(refused >= 1, "{} counts the refused op", device.name);
    }
}

/// The one shared space of a device's catalog.
fn space_of(conn: &rusqlite::Connection) -> String {
    conn.query_row("SELECT id FROM spaces WHERE kind = 'shared'", [], |row| row.get(0))
        .unwrap()
}

async fn wipe_social(device: &Device, space_id: &str) {
    device
        .db
        .with_conn(|conn| {
            conn.execute_batch("DELETE FROM space_comments; DELETE FROM space_likes;")?;
            Ok(())
        })
        .unwrap();
    device.state(space_id).delete_value(SPACE_SOCIAL_CURSOR).await.unwrap();
}

#[tokio::test]
async fn what_a_removed_member_said_stays_for_a_device_that_catches_up_later() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, carlos, beto, space) = family(&world).await;
    let comment = SocialOp::Comment {
        comment_id: comment_id(&[6u8; 16]),
        asset_id: PHOTO.into(),
        text: "Me voy, pero qué foto".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, comment).await);
    settle(&[&ana, &carlos, &beto]).await;
    assert!(ana.spaces().remove_member(&space, CARLOS).await.unwrap());
    settle(&[&ana, &beto]).await;
    assert!(!beto.members(&space).await.contains(&CARLOS));

    wipe_social(&beto, &space).await;
    beto.cycle().await;
    assert_eq!(texts(&beto, &space).await, vec![Some("Me voy, pero qué foto".into())]);
}

#[tokio::test]
async fn a_newcomer_gets_what_was_said_before_they_joined() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    ana.add_asset(&space, PHOTO).await;
    settle(&[&ana, &carlos]).await;
    let comment = SocialOp::Comment {
        comment_id: comment_id(&[7u8; 16]),
        asset_id: PHOTO.into(),
        text: "Para cuando llegue Beto".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, comment).await);
    let liked = SocialOp::Like {
        asset_id: PHOTO.into(),
        on: true,
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, liked).await);
    settle(&[&ana, &carlos]).await;
    // The owner's snapshot carries them from now on.
    ana.engine(&space).request_snapshot().await.unwrap();
    settle(&[&ana, &carlos]).await;
    // The documents go from the channel (the organizer may delete any): only the snapshot can tell the newcomer.
    let layout = ana.context(&space).await.layout;
    let transport = &ana.runtime.transport;
    let refs = transport.list_sync_messages(&layout, 0, 1_000).await.unwrap();
    let social: Vec<i64> = refs
        .iter()
        .filter(|message| message.kind == SyncMessageKind::Social)
        .map(|message| message.message_id)
        .collect();
    assert!(!social.is_empty());
    transport.delete_sync_messages(&layout, &social).await.unwrap();
    assert_eq!(social_documents(&ana, &space).await, 0);

    let beto = world.person("beto", BETO).await;
    admit(&ana, &beto, &space).await;
    settle(&[&ana, &beto]).await;
    assert_eq!(texts(&beto, &space).await, vec![Some("Para cuando llegue Beto".into())]);
    assert_eq!(likes(&beto, &space).await, vec![CARLOS]);
    let mut readers = beto.engine(&space).social_readers().await.unwrap();
    readers.sort_unstable();
    assert!(readers.contains(&ANA) && readers.contains(&CARLOS), "{readers:?}");
}

#[tokio::test]
async fn comments_past_the_daily_limit_are_dropped_by_everyone_else() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, carlos, beto, space) = family(&world).await;
    for index in 0..301u32 {
        let mut random = [0u8; 16];
        random[..4].copy_from_slice(&index.to_be_bytes());
        let comment = SocialOp::Comment {
            comment_id: comment_id(&random),
            asset_id: PHOTO.into(),
            text: format!("spam {index}"),
            hlc: hlc(&carlos),
        };
        assert!(record(&carlos, &ana, &space, comment).await);
    }
    settle(&[&carlos, &ana, &beto]).await;
    for device in [&ana, &beto] {
        assert_eq!(texts(device, &space).await.len(), 300, "{}", device.name);
    }
}

/// A new recovery kit re-keys this person in every shared space (#153), as a device removal does: what they said under
/// the old member key still checks out for a device that catches up later, and so does what they say afterwards.
#[tokio::test]
async fn comments_from_before_and_after_a_new_kit_check_out_for_a_device_that_catches_up() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, carlos, beto, space) = family(&world).await;
    let before = SocialOp::Comment {
        comment_id: comment_id(&[8u8; 16]),
        asset_id: PHOTO.into(),
        text: "Antes del kit".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, before).await);
    settle(&[&ana, &carlos, &beto]).await;

    let version = carlos.key_version(&space).await;
    carlos.spaces().request_rekey(&space, "kit-e2").await.unwrap();
    settle(&[&carlos, &ana, &beto]).await;
    assert_eq!(carlos.key_version(&space).await, version + 1);

    let after = SocialOp::Comment {
        comment_id: comment_id(&[9u8; 16]),
        asset_id: PHOTO.into(),
        text: "Después del kit".into(),
        hlc: hlc(&carlos),
    };
    assert!(record(&carlos, &ana, &space, after).await);
    settle(&[&carlos, &ana, &beto]).await;
    let both = vec![Some("Antes del kit".into()), Some("Después del kit".into())];
    assert_eq!(texts(&ana, &space).await, both);

    wipe_social(&beto, &space).await;
    beto.cycle().await;
    assert_eq!(texts(&beto, &space).await, both);
    assert_eq!(beto.state_value(&space, SKIPPED_OPS).await, None);
}
