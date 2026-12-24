//! What Activity tells about shared spaces: who asks to join, who joined, what ended, whose keys changed and what this
//! device cannot read. Everything is derived from what is stored, with ids that never change, so an item announced once
//! is not announced again after a restart. No notice carries a link, a secret or a key.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bento_domain::activity::{AttentionAction, AttentionKind, MAX_ATTENTION_PER_KIND};
use bento_domain::errors::DomainError;
use bento_domain::space_invites::{InviteState, JoinState, RequestState};
use bento_domain::space_news::{BulkTrash, SPACE_NEWS_DAYS, SpaceEventKind, bulk_trash};
use bento_domain::space_rules::MemberRecord;
use bento_domain::spaces::{SpaceKind, SpaceRole, SpaceRow, SpaceState};
use bento_domain::sync::SyncState;
use bento_domain::sync_state::{BOOTSTRAP, CURSOR, SPACE_NOTICES};
use bento_ports::sync::SyncStateStorePort;

use super::members::key_changed;
use super::news::news_from;
use super::{SharedSpaces, is_mounted};
use crate::sync::shared::SPACE_KEYS_UNREADABLE;

/// How long "you joined" stays in Activity.
const JOINED_HOURS: i64 = 24;
/// How long "someone joined" does: long enough for a device that was off over a weekend.
const MEMBER_JOINED_HOURS: i64 = 72;
/// Waiting for keys is normal for a while: this person's other device may be off.
const UNREADABLE_HOURS: i64 = 24;
/// How long "someone sent many items to the trash" does, since this device found out.
const BULK_TRASH_SHOWN_HOURS: i64 = 72;

/// One Activity item about a shared space.
#[derive(Debug, Clone, PartialEq)]
pub struct SpaceNotice {
    pub id: String,
    pub kind: AttentionKind,
    pub action: AttentionAction,
    pub params: Vec<(&'static str, Value)>,
}

impl SpaceNotice {
    pub fn space_id(&self) -> Option<&str> {
        let (_, value) = self.params.iter().find(|(key, _)| *key == "space_id")?;
        value.as_str()
    }
}

/// What a notice needs once the space itself no longer says it (`SPACE_NOTICES`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct SpaceNote {
    /// Members are deleted when a space ends; the notice still says who organized it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    /// Since when this device waits for keys it cannot read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable_since: Option<DateTime<Utc>>,
    /// When this device first caught up with the space: what others did before is not news here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub news_since: Option<DateTime<Utc>>,
    /// By member: the last time they sent many items to the trash at once.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub bulk_trash: BTreeMap<i64, BulkTrash>,
}

/// Reads and writes the whole document: only the reconciler writes it, under the lifecycle lock.
#[derive(Clone)]
pub(super) struct NoteStore {
    state: Arc<dyn SyncStateStorePort>,
}

impl NoteStore {
    pub(super) fn new(state: Arc<dyn SyncStateStorePort>) -> Self {
        Self { state }
    }

    pub(super) async fn all(&self) -> Result<BTreeMap<String, SpaceNote>, DomainError> {
        let text = self.state.get_value(SPACE_NOTICES).await?;
        // Only words for notices: a document that does not parse is written again.
        Ok(text
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    /// Writes only when something changed.
    async fn save(
        &self,
        before: &BTreeMap<String, SpaceNote>,
        after: &BTreeMap<String, SpaceNote>,
    ) -> Result<(), DomainError> {
        if before == after {
            return Ok(());
        }
        if after.is_empty() {
            return self.state.delete_value(SPACE_NOTICES).await;
        }
        let text = serde_json::to_string(after).map_err(|_| DomainError::integrity("space_notices"))?;
        self.state.set_value(SPACE_NOTICES, &text).await
    }
}

impl SpaceNote {
    /// `error` and `state`: the space's sync loop as it last reported. While it works it reports no error, so only a
    /// cycle that ended well (or another keys error) says that the wait is over.
    fn observe(&mut self, state: Option<SyncState>, error: Option<&str>, now: DateTime<Utc>) {
        match error {
            Some(SPACE_KEYS_UNREADABLE) => {
                self.unreadable_since.get_or_insert(now);
            }
            None if state == Some(SyncState::Idle) => self.unreadable_since = None,
            _ => {}
        }
    }
}

impl SharedSpaces {
    /// Keep the notes of every space up to date, and drop those of dismissed ones.
    pub(super) async fn step_notes(&self) -> Result<(), DomainError> {
        let before = self.notes.all().await?;
        let mut after = BTreeMap::new();
        let now = self.deps.clock.now();
        let me = self.ready_personal().await?.map(|personal| personal.account.user_id);
        for row in self.deps.spaces.list().await? {
            if row.kind != SpaceKind::Shared {
                continue;
            }
            let mut note = before.get(&row.space_id).cloned().unwrap_or_default();
            if is_mounted(row.state) {
                if let Some(name) = self.owner_name(&row).await? {
                    note.owner_name = Some(name);
                }
                let parts = self.parts(&row.space_id)?;
                let (state, error) = self.loop_report(&parts).await?;
                note.observe(state, error.as_deref(), now);
                if note.news_since.is_none() && caught_up(parts.state.as_ref()).await? {
                    note.news_since = Some(now);
                }
                if let (Some(since), Some(me)) = (note.news_since, me) {
                    self.note_bulk_trash(&row.space_id, me, since, now, &mut note).await?;
                }
            } else {
                // Joining again starts anew.
                note.unreadable_since = None;
                note.news_since = None;
                note.bulk_trash.clear();
            }
            if note != SpaceNote::default() {
                after.insert(row.space_id, note);
            }
        }
        self.notes.save(&before, &after).await
    }

    async fn note_bulk_trash(
        &self,
        space_id: &str,
        me: i64,
        since: DateTime<Utc>,
        now: DateTime<Utc>,
        note: &mut SpaceNote,
    ) -> Result<(), DomainError> {
        let trashed = self
            .deps
            .news
            .others_did(space_id, me, SpaceEventKind::Trashed, news_from(since, now))
            .await?;
        let mut times: BTreeMap<i64, Vec<DateTime<Utc>>> = BTreeMap::new();
        for action in trashed {
            times.entry(action.user.user_id).or_default().push(action.at);
        }
        for (user_id, times) in times {
            let known = note.bulk_trash.get(&user_id).cloned();
            if let Some(found) = bulk_trash(known, times, now) {
                note.bulk_trash.insert(user_id, found);
            }
        }
        // Long enough for those items to be no news any more, so forgetting it does not tell it again.
        note.bulk_trash
            .retain(|_, bulk| now - bulk.start.max(bulk.noticed_at) < Duration::days(SPACE_NEWS_DAYS + 2));
        Ok(())
    }

    pub(super) async fn owner_name(&self, row: &SpaceRow) -> Result<Option<String>, DomainError> {
        let Some(owner) = row.owner_user_id else {
            return Ok(None);
        };
        let member = self.deps.registry.member(&row.space_id, owner).await?;
        Ok(member.map(|member| member.name).filter(|name| !name.is_empty()))
    }

    /// The notices of this device now. Fails while the personal vault is closed, unless there is nothing to tell.
    pub async fn notices(&self) -> Result<Vec<SpaceNotice>, DomainError> {
        let mut rows = self.deps.spaces.list().await?;
        rows.retain(|row| row.kind == SpaceKind::Shared);
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let me = self.personal().await?.account.user_id;
        let now = self.deps.clock.now();
        let notes = self.notes.all().await?;
        let mut notices = Vec::new();
        for row in &rows {
            let note = notes.get(&row.space_id).cloned().unwrap_or_default();
            if !is_mounted(row.state) {
                notices.extend(ended_notice(row, note.owner_name));
                continue;
            }
            let members = self.deps.registry.members(&row.space_id, false).await?;
            if row.role == SpaceRole::Owner {
                self.request_notices(&row.space_id, &mut notices).await?;
            } else {
                notices.extend(joined_members(&row.space_id, &members, me, now));
            }
            notices.extend(changed_keys(&row.space_id, &members));
            if note
                .bulk_trash
                .values()
                .any(|bulk| now - bulk.noticed_at < Duration::hours(BULK_TRASH_SHOWN_HOURS))
            {
                // Whoever did it may have left since.
                let everyone = self.deps.registry.members(&row.space_id, true).await?;
                notices.extend(bulk_trash_notices(&row.space_id, &note.bulk_trash, &everyone, now));
            }
            if note
                .unreadable_since
                .is_some_and(|since| now - since >= Duration::hours(UNREADABLE_HOURS))
            {
                notices.push(SpaceNotice {
                    id: format!("space_keys_unreadable:{}", row.space_id),
                    kind: AttentionKind::SpaceKeysUnreadable,
                    action: AttentionAction::OpenSpacePeople,
                    params: vec![("space_id", Value::from(row.space_id.as_str()))],
                });
            }
        }
        for join in self.deps.invites.joins().await? {
            let row = rows
                .iter()
                .find(|row| row.space_id == join.space_id && is_mounted(row.state));
            if let Some(row) = row
                && join.state == JoinState::Completed
                && now - join.updated_at < Duration::hours(JOINED_HOURS)
            {
                notices.push(SpaceNotice {
                    id: format!("space_joined:{}", join.id),
                    kind: AttentionKind::SpaceJoined,
                    action: AttentionAction::OpenSpace,
                    params: vec![
                        ("space_id", Value::from(row.space_id.as_str())),
                        ("name", Value::from(row.name.clone().unwrap_or(join.name))),
                    ],
                });
            }
        }
        let mut seen: BTreeMap<AttentionKind, i64> = BTreeMap::new();
        notices.retain(|notice| {
            let count = seen.entry(notice.kind).or_default();
            *count += 1;
            *count <= MAX_ATTENTION_PER_KIND
        });
        Ok(notices)
    }

    async fn request_notices(&self, space_id: &str, notices: &mut Vec<SpaceNotice>) -> Result<(), DomainError> {
        for invite in self.deps.invites.invites(Some(space_id)).await? {
            if invite.state != InviteState::Open {
                continue;
            }
            for request in self.deps.invites.requests(&invite.id).await? {
                if request.state != RequestState::Pending {
                    continue;
                }
                notices.push(SpaceNotice {
                    id: format!("space_join_request:{}:{}", invite.id, request.user_id),
                    kind: AttentionKind::SpaceJoinRequest,
                    action: AttentionAction::OpenSpacePeople,
                    params: vec![
                        ("space_id", Value::from(space_id)),
                        ("invite_id", Value::from(invite.id.as_str())),
                        ("user_id", Value::from(request.user_id)),
                        ("name", Value::from(request.name)),
                    ],
                });
            }
        }
        Ok(())
    }

    /// Requests waiting for this person's decision.
    pub(super) async fn pending_requests(&self, space_id: &str) -> Result<i64, DomainError> {
        let mut pending = 0;
        for invite in self.deps.invites.invites(Some(space_id)).await? {
            if invite.state == InviteState::Open {
                let requests = self.deps.invites.requests(&invite.id).await?;
                pending += requests
                    .iter()
                    .filter(|request| request.state == RequestState::Pending)
                    .count() as i64;
            }
        }
        Ok(pending)
    }
}

/// Nobody is told about what they did themselves: leaving, or deleting a space they organize.
fn ended_notice(row: &SpaceRow, owner_name: Option<String>) -> Option<SpaceNotice> {
    let kind = match row.state {
        SpaceState::Removed => AttentionKind::SpaceRemoved,
        SpaceState::Closed if row.role != SpaceRole::Owner => AttentionKind::SpaceClosed,
        _ => return None,
    };
    let mut params = vec![("space_id", Value::from(row.space_id.as_str()))];
    if let Some(name) = &row.name {
        params.push(("name", Value::from(name.as_str())));
    }
    if let Some(by) = owner_name.filter(|_| row.role != SpaceRole::Owner) {
        params.push(("by", Value::from(by)));
    }
    Some(SpaceNotice {
        id: format!("{}:{}", kind.as_str(), row.space_id),
        kind,
        action: AttentionAction::DismissSpace,
        params,
    })
}

fn member_notice(id: String, kind: AttentionKind, member: &MemberRecord) -> SpaceNotice {
    SpaceNotice {
        id,
        kind,
        action: AttentionAction::OpenSpacePeople,
        params: vec![
            ("space_id", Value::from(member.space_id.as_str())),
            ("user_id", Value::from(member.user_id)),
            ("name", Value::from(member.name.as_str())),
        ],
    }
}

/// Members who joined after this person did.
fn joined_members(space_id: &str, members: &[MemberRecord], me: i64, now: DateTime<Utc>) -> Vec<SpaceNotice> {
    let Some(mine) = members.iter().find(|member| member.user_id == me) else {
        return Vec::new();
    };
    members
        .iter()
        .filter(|member| member.user_id != me && member.role != SpaceRole::Owner && member.added_at > mine.added_at)
        .filter(|member| now - member.added_at < Duration::hours(MEMBER_JOINED_HOURS))
        .map(|member| {
            let id = format!("space_member_joined:{space_id}:{}", member.user_id);
            member_notice(id, AttentionKind::SpaceMemberJoined, member)
        })
        .collect()
}

fn bulk_trash_notices(
    space_id: &str,
    bulk: &BTreeMap<i64, BulkTrash>,
    members: &[MemberRecord],
    now: DateTime<Utc>,
) -> Vec<SpaceNotice> {
    bulk.iter()
        .filter(|(_, bulk)| now - bulk.noticed_at < Duration::hours(BULK_TRASH_SHOWN_HOURS))
        .map(|(user_id, bulk)| {
            let mut params = vec![
                ("space_id", Value::from(space_id)),
                ("user_id", Value::from(*user_id)),
                ("count", Value::from(bulk.count)),
            ];
            let member = members.iter().find(|member| member.user_id == *user_id);
            if let Some(member) = member.filter(|member| !member.name.is_empty()) {
                params.push(("name", Value::from(member.name.as_str())));
            }
            SpaceNotice {
                id: format!("space_bulk_trash:{space_id}:{user_id}:{}", bulk.start.timestamp()),
                kind: AttentionKind::SpaceBulkTrash,
                action: AttentionAction::OpenSpaceTrash,
                params,
            }
        })
        .collect()
}

/// Whether this device read everything the channel had when it mounted the space.
async fn caught_up(state: &dyn SyncStateStorePort) -> Result<bool, DomainError> {
    Ok(state.get_value(CURSOR).await?.is_some() && state.get_value(BOOTSTRAP).await?.is_none())
}

fn changed_keys(space_id: &str, members: &[MemberRecord]) -> Vec<SpaceNotice> {
    members
        .iter()
        .filter(|member| key_changed(member))
        .map(|member| {
            // Each change is news of its own.
            let id = format!("space_key_changed:{space_id}:{}:{}", member.user_id, member.key_version);
            member_notice(id, AttentionKind::SpaceKeyChanged, member)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spaces::test_support::SPACE_ID;
    use crate::sync::test_support::start;

    fn member(user_id: i64, role: SpaceRole, added_at: DateTime<Utc>) -> MemberRecord {
        MemberRecord {
            space_id: SPACE_ID.into(),
            user_id,
            name: format!("P{user_id}"),
            username: None,
            role,
            sign_pub: vec![user_id as u8; 32],
            box_pub: vec![9; 32],
            key_version: 1,
            added_at,
            removed_at: None,
            left_at: None,
            verified_fingerprint: None,
        }
    }

    fn row(state: SpaceState, role: SpaceRole) -> SpaceRow {
        SpaceRow {
            space_id: SPACE_ID.into(),
            kind: SpaceKind::Shared,
            name: Some("Familia".into()),
            color: Some("green".into()),
            role,
            owner_user_id: Some(1),
            files_channel_id: Some(-1),
            sync_channel_id: Some(-2),
            state,
            created_at: start(),
            joined_at: Some(start()),
            ended_at: Some(start()),
            notify: true,
        }
    }

    #[test]
    fn only_people_who_came_after_me_and_lately_are_news() {
        let hour = Duration::hours(1);
        let members = [
            member(1, SpaceRole::Owner, start()),
            member(2, SpaceRole::Member, start() + hour),
            member(3, SpaceRole::Member, start() + hour * 2),
            member(4, SpaceRole::Member, start() + hour * 3),
        ];
        let ids = |me, now| -> Vec<String> {
            joined_members(SPACE_ID, &members, me, now)
                .into_iter()
                .map(|notice| notice.id)
                .collect()
        };
        let soon = start() + hour * 4;
        assert_eq!(
            ids(3, soon),
            [format!("space_member_joined:{SPACE_ID}:4")],
            "not who was there before"
        );
        assert_eq!(ids(4, soon), Vec::<String>::new());
        assert_eq!(ids(9, soon), Vec::<String>::new(), "not admitted here yet");
        assert_eq!(ids(3, soon + Duration::hours(72)), Vec::<String>::new());
    }

    #[test]
    fn the_end_is_told_to_whoever_did_not_cause_it() {
        let by = || Some("Ana".to_string());
        let removed = ended_notice(&row(SpaceState::Removed, SpaceRole::Member), by()).unwrap();
        assert_eq!(removed.kind, AttentionKind::SpaceRemoved);
        assert_eq!(removed.action, AttentionAction::DismissSpace);
        assert_eq!(
            removed.params,
            [
                ("space_id", Value::from(SPACE_ID)),
                ("name", Value::from("Familia")),
                ("by", Value::from("Ana"))
            ]
        );
        let closed = ended_notice(&row(SpaceState::Closed, SpaceRole::Member), None).unwrap();
        assert_eq!(closed.id, format!("space_closed:{SPACE_ID}"));
        assert!(ended_notice(&row(SpaceState::Closed, SpaceRole::Owner), by()).is_none());
        assert!(ended_notice(&row(SpaceState::Left, SpaceRole::Member), by()).is_none());
    }

    #[test]
    fn the_wait_for_keys_survives_the_cycles_that_try_again() {
        let mut note = SpaceNote::default();
        note.observe(Some(SyncState::Paused), Some(SPACE_KEYS_UNREADABLE), start());
        let later = start() + Duration::hours(2);
        note.observe(Some(SyncState::Syncing), None, later);
        note.observe(Some(SyncState::Offline), Some("telegram_network"), later);
        note.observe(Some(SyncState::Paused), Some(SPACE_KEYS_UNREADABLE), later);
        assert_eq!(note.unreadable_since, Some(start()));
        note.observe(Some(SyncState::Idle), None, later);
        assert_eq!(note.unreadable_since, None);
    }

    #[test]
    fn many_items_in_the_trash_are_told_for_three_days_under_one_id() {
        let bulk = |count| {
            BTreeMap::from([(
                2,
                BulkTrash {
                    start: start(),
                    count,
                    ahead: 0,
                    noticed_at: start() + Duration::hours(5),
                },
            )])
        };
        let members = [member(2, SpaceRole::Member, start())];
        let first = bulk_trash_notices(SPACE_ID, &bulk(201), &members, start() + Duration::hours(5));
        assert_eq!(first[0].kind, AttentionKind::SpaceBulkTrash);
        assert_eq!(first[0].action, AttentionAction::OpenSpaceTrash);
        assert_eq!(
            first[0].params,
            [
                ("space_id", Value::from(SPACE_ID)),
                ("user_id", Value::from(2)),
                ("count", Value::from(201)),
                ("name", Value::from("P2")),
            ]
        );
        let later = bulk_trash_notices(SPACE_ID, &bulk(420), &members, start() + Duration::hours(76));
        assert_eq!(later[0].id, first[0].id, "it grows, and is not told again");
        assert!(bulk_trash_notices(SPACE_ID, &bulk(420), &members, start() + Duration::hours(77)).is_empty());
    }

    #[test]
    fn a_changed_key_is_news_only_where_that_person_was_verified() {
        let mut carlos = member(2, SpaceRole::Member, start());
        assert!(changed_keys(SPACE_ID, std::slice::from_ref(&carlos)).is_empty());
        carlos.verified_fingerprint = Some(super::super::members::key_fingerprint(&carlos.sign_pub));
        assert!(changed_keys(SPACE_ID, std::slice::from_ref(&carlos)).is_empty());
        carlos.sign_pub = vec![77; 32];
        carlos.key_version = 2;
        let notices = changed_keys(SPACE_ID, std::slice::from_ref(&carlos));
        assert_eq!(notices[0].id, format!("space_key_changed:{SPACE_ID}:2:2"));
    }
}
