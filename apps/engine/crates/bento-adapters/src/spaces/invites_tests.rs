//! Tests of `SQLiteSpaceInvites` over a temporary catalog.

use chrono::{DateTime, Duration, TimeZone, Utc};

use bento_domain::space_invites::{InviteRequestRow, InviteRow, InviteState, JoinRow, JoinState, RequestState};
use bento_ports::spaces::SpaceInviteRepositoryPort;

use super::SQLiteSpaceInvites;
use crate::sync::test_support::{TestDb, now_text};

const SPACE: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
const OTHER: &str = "spc_BBBBBBBBBBBBBBBBBBBBBB";

fn at(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 10, 0, 0).unwrap() + Duration::minutes(minutes)
}

fn setup() -> (TestDb, SQLiteSpaceInvites) {
    let db = TestDb::new();
    for space in [SPACE, OTHER] {
        db.exec(&format!(
            "INSERT INTO spaces (id, kind, role, state, created_at, updated_at) \
             VALUES ('{space}', 'shared', 'owner', 'active', '{0}', '{0}')",
            now_text()
        ));
    }
    let invites = SQLiteSpaceInvites::new(db.db.clone());
    (db, invites)
}

fn invite(id: &str, space_id: &str, created: i64) -> InviteRow {
    InviteRow {
        id: id.into(),
        space_id: space_id.into(),
        created_at: at(created),
        expires_at: at(created + 60),
        state: InviteState::Open,
        approved_user_id: None,
        completed_at: None,
    }
}

fn request(user_id: i64, requested: i64) -> InviteRequestRow {
    InviteRequestRow {
        invite_id: "inv_1".into(),
        user_id,
        name: format!("User {user_id}"),
        username: Some(format!("user{user_id}")),
        is_contact: Some(true),
        requested_at: at(requested),
        state: RequestState::Pending,
    }
}

fn join(id: &str, created: i64) -> JoinRow {
    JoinRow {
        id: id.into(),
        // Joined spaces have no `spaces` row yet.
        space_id: "spc_CCCCCCCCCCCCCCCCCCCCCC".into(),
        invite_id: "inv_9".into(),
        name: "Family".into(),
        color: Some("indigo".into()),
        owner_name: Some("Ana".into()),
        owner_user_id: Some(100),
        state: JoinState::WaitingApproval,
        error_code: None,
        created_at: at(created),
        expires_at: at(created + 60),
        updated_at: at(created),
    }
}

#[tokio::test]
async fn invites_round_trip_newest_first_and_keep_their_requests_when_saved_again() {
    let (db, repo) = setup();
    let mut first = invite("inv_1", SPACE, 0);
    let second = invite("inv_2", SPACE, 5);
    let elsewhere = invite("inv_3", OTHER, 3);
    for row in [&first, &second, &elsewhere] {
        repo.save_invite(row).await.unwrap();
    }
    assert_eq!(
        repo.invites(Some(SPACE)).await.unwrap(),
        vec![second.clone(), first.clone()]
    );
    assert_eq!(
        repo.invites(None).await.unwrap(),
        vec![second, elsewhere, first.clone()]
    );
    assert!(repo.invite("inv_missing").await.unwrap().is_none());

    let (late, mut early) = (request(200, 9), request(300, 8));
    repo.save_request(&late).await.unwrap();
    repo.save_request(&early).await.unwrap();

    first.state = InviteState::Completed;
    first.approved_user_id = Some(300);
    first.completed_at = Some(at(20));
    repo.save_invite(&first).await.unwrap();
    assert_eq!(repo.invite("inv_1").await.unwrap(), Some(first));
    assert_eq!(repo.requests("inv_1").await.unwrap(), vec![early.clone(), late.clone()]);

    early.state = RequestState::Approved;
    early.username = None;
    for is_contact in [Some(false), None, Some(true), None] {
        early.is_contact = is_contact;
        repo.save_request(&early).await.unwrap();
        assert_eq!(repo.requests("inv_1").await.unwrap(), vec![early.clone(), late.clone()]);
    }
    assert!(repo.requests("inv_2").await.unwrap().is_empty());
    assert_eq!(
        db.count("SELECT COUNT(*) FROM space_invites WHERE sync_link IS NOT NULL OR files_link IS NOT NULL"),
        0
    );
}

#[tokio::test]
async fn an_invite_needs_its_space_and_a_request_its_invite() {
    let (_db, repo) = setup();
    assert!(repo.save_invite(&invite("inv_1", "spc_missing", 0)).await.is_err());
    assert!(repo.save_request(&request(200, 0)).await.is_err());
}

#[tokio::test]
async fn joins_round_trip_newest_first() {
    let (db, repo) = setup();
    let (mut old, new) = (join("join_1", 0), join("join_2", 5));
    repo.save_join(&old).await.unwrap();
    repo.save_join(&new).await.unwrap();
    old.state = JoinState::Failed;
    old.error_code = Some("space_grant_invalid".into());
    old.updated_at = at(9);
    repo.save_join(&old).await.unwrap();
    assert_eq!(repo.joins().await.unwrap(), vec![new.clone(), old.clone()]);
    assert_eq!(repo.join("join_1").await.unwrap(), Some(old));
    repo.delete_join("join_1").await.unwrap();
    repo.delete_join("join_1").await.unwrap();
    assert_eq!(repo.joins().await.unwrap(), vec![new]);

    db.exec("UPDATE space_joins SET state = 'unknown'");
    assert_eq!(repo.joins().await.unwrap_err().code, "internal_error");
}
