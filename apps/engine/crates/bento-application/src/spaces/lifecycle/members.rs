//! The people of a space: listing, removal, and the key changes that follow a removal, a member who left, a removed
//! device of one's own or "Reparar acceso".
//!
//! A keys message may lose its epoch to another one (S35-R7), so nothing here counts as done when it is posted: only
//! once this device applied it from the channel. One message carries every removal and re-key that is waiting.

use std::collections::BTreeMap;

use chrono::Duration;
use serde_json::{Value, json};

use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::space_invites::{InviteState, RepairForecast, RequestState, SPACE_REQUEST_CHANGED, invite_error};
use bento_domain::space_rules::MemberRecord;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SPACE_NOT_READY, SpaceKind, SpacePerson, SpaceRole};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{
    BOOTSTRAP, CURSOR, SNAPSHOT_REQUESTED_AT, SPACE_POSTED_KEYS, SPACE_REMOVED_USERS, SPACE_SNAPSHOT_EPOCH,
};
use bento_ports::spaces::SpaceContext;

use super::steps::{RekeyStep, RemovalStep, SpaceSteps};
use super::{ReconcileReport, SharedSpaces, SpaceParts, is_mounted};
use crate::spaces::keys::{
    PostedKeys, SPACE_MEMBER_NOT_FOUND, SPACE_OWNER_CANNOT_BE_REMOVED, SPACE_SYNC_PENDING, safety_emojis,
};
use crate::sync::shared::MissingKey;
use crate::sync::state::{SyncStateValues, format_timestamp};

/// How long new keys of the organizer wait for a member registered already to get their grant.
const REKEY_HOLD_MINUTES: i64 = 15;

/// A member as this person sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberView {
    pub record: MemberRecord,
    pub me: bool,
    /// This person compared the emojis of the key the member has now.
    pub verified: bool,
    /// They did for another key.
    pub key_changed: bool,
    /// `None` for this person, and while the space's keys are not open here.
    pub safety_emojis: Option<Vec<String>>,
}

/// What `space_members.verified_fingerprint` holds for a key.
pub(super) fn key_fingerprint(sign_pub: &[u8]) -> String {
    b64url_encode(sign_pub)
}

pub(super) fn key_changed(member: &MemberRecord) -> bool {
    member
        .verified_fingerprint
        .as_deref()
        .is_some_and(|mark| mark != key_fingerprint(&member.sign_pub))
}

fn member_not_found() -> DomainError {
    DomainError::simple(SPACE_MEMBER_NOT_FOUND, "Member not found")
}

impl SharedSpaces {
    /// Owner first, then by `added_at`.
    pub async fn members(&self, space_id: &str, include_former: bool) -> Result<Vec<MemberRecord>, DomainError> {
        self.row(space_id).await?;
        self.deps.registry.members(space_id, include_former).await
    }

    /// [`SharedSpaces::members`] with what this person knows of each.
    pub async fn people(&self, space_id: &str, include_former: bool) -> Result<Vec<MemberView>, DomainError> {
        let records = self.members(space_id, include_former).await?;
        let mut views = Vec::with_capacity(records.len());
        for record in records {
            views.push(self.person_view(record).await?);
        }
        Ok(views)
    }

    pub async fn person(&self, space_id: &str, user_id: i64) -> Result<MemberView, DomainError> {
        self.row(space_id).await?;
        let record = self.deps.registry.member(space_id, user_id).await?;
        self.person_view(record.ok_or_else(member_not_found)?).await
    }

    async fn person_view(&self, record: MemberRecord) -> Result<MemberView, DomainError> {
        let personal = self.deps.sessions.current(PERSONAL_SPACE_ID).await?;
        let me = personal.is_some_and(|context| context.account.user_id == record.user_id);
        let safety_emojis = if me || self.deps.sessions.current(&record.space_id).await?.is_none() {
            None
        } else {
            // A key that is not one shows no emojis; it must not hide everybody else.
            self.safety_emojis(&record.space_id, record.user_id)
                .await
                .ok()
                .filter(|emojis| !emojis.is_empty())
        };
        let key_changed = key_changed(&record);
        Ok(MemberView {
            me,
            verified: record.verified_fingerprint.is_some() && !key_changed,
            key_changed,
            safety_emojis,
            record,
        })
    }

    /// Record that this person compared the emojis with a member and they are the same, or clear the mark. It is kept
    /// for that member's present key: with another one it no longer counts. `shown`: the emojis that were on the screen
    /// (`space_request_changed` when they are not those of the present key). Nothing else marks anybody as verified.
    pub async fn verify_member(
        &self,
        space_id: &str,
        user_id: i64,
        verified: bool,
        shown: Option<&[String]>,
    ) -> Result<MemberView, DomainError> {
        self.row(space_id).await?;
        let member = self
            .deps
            .registry
            .member(space_id, user_id)
            .await?
            .ok_or_else(member_not_found)?;
        let mark = if verified {
            let emojis = self.safety_emojis(space_id, user_id).await?;
            if emojis.is_empty() {
                return Err(DomainError::validation_failed(
                    "There is nothing to compare with yourself",
                    details! {"field" => "user_id"},
                ));
            }
            if shown.is_some_and(|shown| shown != emojis.as_slice()) {
                return Err(invite_error(SPACE_REQUEST_CHANGED));
            }
            Some(key_fingerprint(&member.sign_pub))
        } else {
            None
        };
        self.deps
            .registry
            .set_verified(space_id, user_id, mark.as_deref())
            .await?;
        self.person(space_id, user_id).await
    }

    /// The emojis this person and `user_id` compare. Empty for this person. The own side is the key this device holds,
    /// not the registry's: the organizer writes the registry, and a swapped key there must show (S11).
    pub async fn safety_emojis(&self, space_id: &str, user_id: i64) -> Result<Vec<String>, DomainError> {
        let context = self.deps.sessions.require(space_id).await?;
        if user_id == context.account.user_id {
            return Ok(Vec::new());
        }
        let signer = context
            .member
            .as_ref()
            .ok_or_else(|| DomainError::space_not_ready(space_id))?;
        let mine = self.deps.crypto.sign_public_key(&signer.keys())?;
        let theirs = self
            .deps
            .registry
            .member(space_id, user_id)
            .await?
            .ok_or_else(member_not_found)?;
        safety_emojis(self.deps.crypto.as_ref(), space_id, &mine, &theirs.sign_pub)
    }

    /// The Telegram photo of a member, or of someone who asks to join.
    pub async fn member_photo(&self, space_id: &str, user_id: i64) -> Result<Option<Vec<u8>>, DomainError> {
        self.row(space_id).await?;
        let mut known = self.deps.registry.member(space_id, user_id).await?.is_some();
        if !known {
            for invite in self.deps.invites.invites(Some(space_id)).await? {
                let requests = self.deps.invites.requests(&invite.id).await?;
                known |= requests
                    .iter()
                    .any(|request| request.user_id == user_id && request.state != RequestState::Dismissed);
            }
        }
        if !known {
            return Err(member_not_found());
        }
        self.deps.telegram.profile_photo(user_id).await
    }

    /// Remove a member: out of both channels, then new keys without them. Returns whether Telegram took them out
    /// already. The removal is done once `SpaceOverview::pending_removals` no longer lists them (S35-R7).
    pub async fn remove_member(&self, space_id: &str, user_id: i64) -> Result<bool, DomainError> {
        let _guard = self.locks.space(space_id).await;
        let context = self.owned(space_id).await?;
        if self.deps.registry.registry(space_id).await?.is_owner(user_id) {
            return Err(DomainError::simple(
                SPACE_OWNER_CANNOT_BE_REMOVED,
                "The space owner cannot be removed",
            ));
        }
        let member = self
            .deps
            .registry
            .member(space_id, user_id)
            .await?
            .ok_or_else(member_not_found)?;
        if member.removed_at.is_some() && !self.removal_pending(space_id, user_id).await? {
            return Ok(true);
        }
        let parts = self.parts(space_id)?;
        let (floor, _) = self.position(&parts).await?;
        self.add_removal(space_id, user_id, floor).await?;
        let telegram_removed = match self.ban(&context, user_id).await {
            Ok(()) => true,
            Err(error) => {
                tracing::info!("Removing a member from Telegram will be tried again ({})", error.code);
                false
            }
        };
        self.step_members(space_id, &mut ReconcileReport::default()).await;
        Ok(telegram_removed)
    }

    /// "Reparar acceso": new keys for the current members, and past any epoch whose key this device could not take.
    /// Whoever posted such an epoch is removed from the space (S35-R3).
    pub async fn repair_access(&self, space_id: &str) -> Result<(), DomainError> {
        let _guard = self.locks.space(space_id).await;
        self.owned(space_id).await?;
        let (floor, _) = self.position(&self.parts(space_id)?).await?;
        self.steps
            .update(space_id, |steps| {
                steps.repair.get_or_insert(floor);
            })
            .await?;
        self.step_members(space_id, &mut ReconcileReport::default()).await;
        Ok(())
    }

    /// Change this person's keys in one space after `device_id` was removed from the personal vault. Ask only once
    /// the personal vault's own keys were rotated: the new space keys are published under them.
    pub async fn request_rekey(&self, space_id: &str, device_id: &str) -> Result<(), DomainError> {
        let _guard = self.locks.space(space_id).await;
        self.add_rekey(space_id, device_id).await?;
        self.step_members(space_id, &mut ReconcileReport::default()).await;
        Ok(())
    }

    /// [`SharedSpaces::request_rekey`] in every mounted shared space. Only records what to do; `reconcile` does it.
    /// So it waits for no space.
    pub async fn device_removed(&self, device_id: &str) -> Result<(), DomainError> {
        let _guard = self.locks.shared().await;
        for row in self.deps.spaces.list().await? {
            if row.kind == SpaceKind::Shared && is_mounted(row.state) {
                match self.add_rekey(&row.space_id, device_id).await {
                    // Without its keys this device cannot change them; one that has them can.
                    Err(error) if error.code == SPACE_NOT_READY => {
                        tracing::warn!("A shared space could not be given new keys after a device removal");
                    }
                    result => result?,
                }
            }
        }
        Ok(())
    }

    pub(super) async fn removal_pending(&self, space_id: &str, user_id: i64) -> Result<bool, DomainError> {
        let steps = self.steps.get(space_id).await?;
        Ok(steps.removals.iter().any(|removal| removal.user_id == user_id))
    }

    /// Carry on with the removals and key changes of a mounted space. Local work only when there is nothing to do.
    pub(super) async fn step_members(&self, space_id: &str, report: &mut ReconcileReport) {
        if let Err(error) = self.advance_members(space_id, report).await {
            tracing::info!(
                "Changing the members or keys of a shared space will be tried again ({})",
                error.code
            );
            report.failed(space_id, &error);
        }
    }

    pub(super) async fn add_removal(&self, space_id: &str, user_id: i64, from_epoch: i64) -> Result<(), DomainError> {
        let started_at = self.deps.clock.now();
        self.steps
            .update(space_id, move |steps| {
                if !steps.removals.iter().any(|removal| removal.user_id == user_id) {
                    steps.removals.push(RemovalStep {
                        user_id,
                        from_epoch,
                        started_at,
                    });
                }
            })
            .await
    }

    async fn add_rekey(&self, space_id: &str, device_id: &str) -> Result<(), DomainError> {
        let context = self.deps.sessions.require(space_id).await?;
        let from_version = key_version(&context);
        let device_id = device_id.to_string();
        self.steps
            .update(space_id, move |steps| {
                if !steps.rekeys.iter().any(|rekey| rekey.device_id == device_id) {
                    steps.rekeys.push(RekeyStep {
                        device_id,
                        from_version,
                        held_since: None,
                    });
                }
            })
            .await
    }

    async fn ban(&self, context: &SpaceContext, user_id: i64) -> Result<(), DomainError> {
        // Sync first: what they could still damage there matters more than what they could still read.
        for channel_id in [context.layout.sync_channel_id, context.layout.files_channel_id] {
            self.deps.telegram.remove_member(channel_id, user_id).await?;
        }
        Ok(())
    }

    async fn advance_members(&self, space_id: &str, report: &mut ReconcileReport) -> Result<(), DomainError> {
        let Some(context) = self.deps.sessions.current(space_id).await? else {
            return Ok(());
        };
        let parts = self.parts(space_id)?;
        let is_owner = self.row(space_id).await?.role == SpaceRole::Owner;
        let (floor, missing) = self.position(&parts).await?;
        self.settle_steps(space_id, &parts, &context, floor, missing.is_some())
            .await?;
        if is_owner && missing.is_none() && self.caught_up(&parts).await? {
            self.request_epoch_snapshot(&parts, &context, floor).await?;
            // Someone who left still holds the keys: they go like anyone removed.
            for member in self.deps.registry.members(space_id, true).await? {
                if member.left_at.is_some() && member.removed_at.is_none() {
                    self.add_removal(space_id, member.user_id, floor).await?;
                }
            }
        }
        let mut steps = self.steps.get(space_id).await?;
        if steps.removals.is_empty() && steps.rekeys.is_empty() && steps.repair.is_none() {
            return Ok(());
        }
        report.pending = true;
        if !is_owner {
            if steps.rekeys.is_empty() || missing.is_some() || self.keys_in_flight(&parts, floor).await? {
                return Ok(());
            }
            let posted = parts.writer.rekey(&context, &[]).await.map(|(posted, _)| posted);
            return self.note_posted(&parts, posted).await;
        }

        if let (Some(missing), Some(_)) = (&missing, steps.repair) {
            if let Some(offender) = self.offender(&context, missing).await? {
                self.add_removal(space_id, offender.user_id, floor).await?;
                steps = self.steps.get(space_id).await?;
            }
        }
        let rekey = !steps.rekeys.is_empty() && !self.rekey_held(space_id).await?;
        let mut leaving = Vec::new();
        for removal in &steps.removals {
            let Some(member) = self.deps.registry.member(space_id, removal.user_id).await? else {
                continue;
            };
            // Their row says removed only after Telegram took them out.
            if member.removed_at.is_none() {
                self.ban(&context, removal.user_id).await?;
            }
            leaving.push(member);
        }
        if self.keys_in_flight(&parts, floor).await? {
            return Ok(());
        }
        if missing.is_some() {
            // Only a repair goes past a missing key; the removals follow once this device holds a key again.
            if steps.repair.is_some() {
                let posted = parts.writer.write_keys_message(&context, &[], None).await;
                self.note_posted(&parts, posted).await?;
            }
            return Ok(());
        }
        let mut ops = Vec::new();
        for member in &leaving {
            if member.removed_at.is_none() && member.left_at.is_none() {
                let now = self.deps.clock.now();
                ops.push(parts.writer.remove_member_op(&context, member.user_id, now).await?);
            }
        }
        if !ops.is_empty() {
            parts.writer.record_ops(&context, &ops).await?;
        }
        if !self.registry_settled(&parts).await? {
            return self.request_sync(&parts).await;
        }
        let removed: Vec<i64> = leaving.iter().map(|member| member.user_id).collect();
        if removed.is_empty() && !rekey && steps.repair.is_none() {
            return Ok(());
        }
        let posted = if rekey {
            parts.writer.rekey(&context, &removed).await.map(|(posted, _)| posted)
        } else {
            parts.writer.write_keys_message(&context, &removed, None).await
        };
        self.note_posted(&parts, posted).await
    }

    /// Whom a repair past `missing` removes: whoever posted that epoch, unless it was this person or nobody the space
    /// knows.
    async fn offender(
        &self,
        context: &SpaceContext,
        missing: &MissingKey,
    ) -> Result<Option<MemberRecord>, DomainError> {
        match missing.sender.filter(|sender| *sender != context.account.user_id) {
            Some(sender) => self.deps.registry.member(&context.space_id, sender).await,
            None => Ok(None),
        }
    }

    /// What [`SharedSpaces::repair_access`] would do now to a space this person organizes. `None` while no key is
    /// missing.
    pub(super) async fn repair_forecast(
        &self,
        space_id: &str,
        parts: &SpaceParts,
    ) -> Result<Option<RepairForecast>, DomainError> {
        let Some(missing) = self.position(parts).await?.1 else {
            return Ok(None);
        };
        let Some(context) = self.deps.sessions.current(space_id).await? else {
            return Ok(None);
        };
        // Someone removed already is not removed again.
        let offender = self.offender(&context, &missing).await?;
        Ok(Some(RepairForecast {
            epoch: missing.epoch,
            removes: offender
                .filter(|member| member.removed_at.is_none())
                .map(|member| SpacePerson {
                    user_id: member.user_id,
                    name: Some(member.name),
                }),
        }))
    }

    /// Whether the organizer's own new keys wait: an invitation's link vouches only for the organizer's current ones, so
    /// someone registered with it and not granted yet would be left without a way to get the space's keys. Never for
    /// longer than [`REKEY_HOLD_MINUTES`]: a lost device must not keep working.
    async fn rekey_held(&self, space_id: &str) -> Result<bool, DomainError> {
        let registry = self.deps.registry.registry(space_id).await?;
        let waiting = self.deps.invites.invites(Some(space_id)).await?.iter().any(|invite| {
            invite.state == InviteState::Approved
                && invite
                    .approved_user_id
                    .and_then(|user_id| registry.member(user_id))
                    .is_some_and(|member| member.is_active())
        });
        if !waiting {
            return Ok(false);
        }
        let now = self.deps.clock.now();
        self.steps
            .update(space_id, move |steps| {
                for rekey in &mut steps.rekeys {
                    rekey.held_since.get_or_insert(now);
                }
            })
            .await?;
        let limit = Duration::minutes(REKEY_HOLD_MINUTES);
        let steps = self.steps.get(space_id).await?;
        Ok(steps
            .rekeys
            .iter()
            .all(|rekey| rekey.held_since.is_some_and(|since| now - since < limit)))
    }

    /// Drop the steps an applied keys message finished.
    async fn settle_steps(
        &self,
        space_id: &str,
        parts: &SpaceParts,
        context: &SpaceContext,
        floor: i64,
        key_missing: bool,
    ) -> Result<(), DomainError> {
        let removed: BTreeMap<i64, i64> = parts
            .state
            .get_value(SPACE_REMOVED_USERS)
            .await?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let version = key_version(context);
        self.steps
            .update(space_id, move |steps| {
                drop_finished(steps, &removed, version, floor, key_missing)
            })
            .await
    }

    /// Whether this device replayed the channel: before that it meets people who left long ago.
    pub(super) async fn caught_up(&self, parts: &SpaceParts) -> Result<bool, DomainError> {
        Ok(parts.state.get_value(CURSOR).await?.is_some() && parts.state.get_value(BOOTSTRAP).await?.is_none())
    }

    /// Every epoch gets a snapshot soon after it starts: whoever missed the keys message that opened it recovers from
    /// there (S35-R1), and after a repair nobody needs the damaged stretch of the channel (S35-R3).
    async fn request_epoch_snapshot(
        &self,
        parts: &SpaceParts,
        context: &SpaceContext,
        floor: i64,
    ) -> Result<(), DomainError> {
        let values = SyncStateValues::new(parts.state.clone());
        if context.keyring.current_epoch != floor || values.get_int(SPACE_SNAPSHOT_EPOCH, 1).await? >= floor {
            return Ok(());
        }
        let now = format_timestamp(self.deps.clock.now());
        parts.state.set_value(SNAPSHOT_REQUESTED_AT, &now).await?;
        values.set_int(SPACE_SNAPSHOT_EPOCH, floor).await
    }

    /// Whether a keys message of this device waits to be met in the channel.
    pub(super) async fn keys_in_flight(&self, parts: &SpaceParts, floor: i64) -> Result<bool, DomainError> {
        let values = SyncStateValues::new(parts.state.clone());
        let Some(posted) = values.get_json(SPACE_POSTED_KEYS).await? else {
            return Ok(false);
        };
        let int = |key: &str| posted.get(key).and_then(Value::as_i64).unwrap_or(0);
        let cursor = values.get_int(CURSOR, 0).await?;
        Ok(int("epoch") > floor && int("message_id") > cursor)
    }

    pub(super) async fn note_posted(
        &self,
        parts: &SpaceParts,
        posted: Result<PostedKeys, DomainError>,
    ) -> Result<(), DomainError> {
        match posted {
            Ok(posted) => {
                let note = json!({"epoch": posted.keyring.current_epoch, "message_id": posted.message_id});
                parts.state.set_value(SPACE_POSTED_KEYS, &note.to_string()).await?;
            }
            // This device has to post or read something first.
            Err(error) if error.code == SPACE_SYNC_PENDING => {}
            Err(error) => return Err(error),
        }
        self.request_sync(parts).await
    }
}

fn key_version(context: &SpaceContext) -> i64 {
    context.member.as_ref().map_or(0, |member| member.keys().key_version)
}

/// `removed`: the last accepted keys message that removed each person; `version`: this person's current key version.
fn drop_finished(steps: &mut SpaceSteps, removed: &BTreeMap<i64, i64>, version: i64, floor: i64, key_missing: bool) {
    steps
        .removals
        .retain(|step| removed.get(&step.user_id).is_none_or(|epoch| *epoch <= step.from_epoch));
    steps.rekeys.retain(|step| version <= step.from_version);
    if !key_missing && steps.repair.is_some_and(|from| floor > from) {
        steps.repair = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::start;

    fn steps() -> SpaceSteps {
        SpaceSteps {
            removals: vec![RemovalStep {
                user_id: 7,
                from_epoch: 2,
                started_at: start(),
            }],
            rekeys: vec![RekeyStep {
                device_id: "dev_old".into(),
                from_version: 1,
                held_since: None,
            }],
            repair: Some(2),
            ..SpaceSteps::default()
        }
    }

    #[test]
    fn a_removal_stays_until_an_accepted_message_names_that_person() {
        // Epoch 3 went to another keys message, which removed someone else.
        let mut lost = steps();
        drop_finished(&mut lost, &BTreeMap::from([(8, 3)]), 1, 3, false);
        assert_eq!(lost.removals.len(), 1);
        // An older removal of the same person is not this one.
        drop_finished(&mut lost, &BTreeMap::from([(7, 2)]), 1, 3, false);
        assert_eq!(lost.removals.len(), 1);
        drop_finished(&mut lost, &BTreeMap::from([(7, 4)]), 1, 4, false);
        assert!(lost.removals.is_empty());
    }

    #[test]
    fn a_repair_ends_only_when_no_key_is_missing() {
        let mut chained = steps();
        drop_finished(&mut chained, &BTreeMap::new(), 1, 4, true);
        assert_eq!(chained.repair, Some(2));
        drop_finished(&mut chained, &BTreeMap::new(), 1, 5, false);
        assert_eq!(chained.repair, None);
    }

    #[test]
    fn a_rekey_ends_with_a_newer_key_version() {
        let mut steps = steps();
        drop_finished(&mut steps, &BTreeMap::new(), 1, 3, false);
        assert_eq!(steps.rekeys.len(), 1);
        drop_finished(&mut steps, &BTreeMap::new(), 2, 3, false);
        assert!(steps.rekeys.is_empty());
    }
}
