//! The end of a shared space on this device: leaving, deleting, losing access, and deleting what is left of it.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use bento_domain::details;
use bento_domain::errors::{DomainError, STORAGE_UNAVAILABLE};
use bento_domain::space_invites::{SPACE_CONFIRM_MISMATCH, invite_error, uploads_pending};
use bento_domain::space_membership::{
    invite_store_name, join_store_name, keyring_store_name, member_store_name, pending_store_name,
};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SPACE_NOT_FOUND, SpaceEndReason, SpaceKind, SpaceRole, SpaceRow};
use bento_domain::sync_state::{
    DEVICE_REMOVED, SPACE_ACCESS_FAILURES, SPACE_CHANNELS_MET, SPACE_DELETED_AT, SPACE_FORGET_PENDING,
};
use bento_ports::spaces::{CHANNEL_NOT_LISTED, ChannelRole};

use super::{ReconcileReport, SharedSpaces, SpaceParts, is_mounted};
use crate::spaces::keys::{SPACE_OWNER_CANNOT_LEAVE, SPACE_SYNC_PENDING};
use crate::sync::shared::{SPACE_KEYS_MISSING_CODE, SPACE_KEYS_UNREADABLE, epoch_gap, pending_registry_ops};

/// Refusals of both channels in a row, and the time they span, that count as having been removed.
const ACCESS_LOST_CYCLES: i64 = 3;
const ACCESS_LOST_MINUTES: i64 = 10;
/// Checks closer together than this count as one.
const ACCESS_CHECK_SECONDS: i64 = 60;
/// Leaving or deleting does not wait for the others to be told for longer than this.
const ANNOUNCE_HOURS: i64 = 24;

/// Explicit refusals of both channels in a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AccessFailures {
    count: i64,
    first_at: DateTime<Utc>,
    last_at: DateTime<Utc>,
}

impl AccessFailures {
    /// Both channels refused this account at `now`.
    pub(super) fn again(held: Option<Self>, now: DateTime<Utc>) -> Self {
        match held {
            None => Self {
                count: 1,
                first_at: now,
                last_at: now,
            },
            Some(held) if now - held.last_at < Duration::seconds(ACCESS_CHECK_SECONDS) => held,
            Some(held) => Self {
                count: held.count + 1,
                last_at: now,
                ..held
            },
        }
    }

    pub(super) fn is_removal(&self) -> bool {
        self.count >= ACCESS_LOST_CYCLES && self.last_at - self.first_at >= Duration::minutes(ACCESS_LOST_MINUTES)
    }
}

fn channels(row: &SpaceRow) -> impl Iterator<Item = i64> {
    [row.files_channel_id, row.sync_channel_id].into_iter().flatten()
}

impl SharedSpaces {
    /// Leave a space someone else organizes. What this person added stays in it, except what this device has not sent
    /// yet: that would be lost, so without `discard_pending` this fails with `space_uploads_pending` and says how much
    /// it is. Asking again with `discard_pending` also frees a departure that waits for it.
    pub async fn leave(&self, space_id: &str, discard_pending: bool) -> Result<(), DomainError> {
        let _guard = self.locks.space(space_id).await;
        let row = self.row(space_id).await?;
        if !is_mounted(row.state) {
            return Err(DomainError::space_not_found(space_id));
        }
        if row.role == SpaceRole::Owner {
            return Err(DomainError::simple(
                SPACE_OWNER_CANNOT_LEAVE,
                "The space owner cannot leave without deleting it",
            ));
        }
        self.personal().await?;
        if !discard_pending && let Some(error) = self.unsent(space_id, &self.parts(space_id)?).await? {
            return Err(error);
        }
        let now = self.deps.clock.now();
        self.steps
            .update(space_id, move |steps| {
                steps.leave.get_or_insert(now);
                steps.leave_discards |= discard_pending;
            })
            .await?;
        self.step_ended(space_id, &mut ReconcileReport::default()).await;
        Ok(())
    }

    /// Delete a space this person organizes, for everyone. `confirm_name` must be its name.
    pub async fn delete(&self, space_id: &str, confirm_name: &str) -> Result<(), DomainError> {
        let _guard = self.locks.space(space_id).await;
        self.owned(space_id).await?;
        let row = self.row(space_id).await?;
        if row.name.as_deref().map(str::trim) != Some(confirm_name.trim()) {
            return Err(invite_error(SPACE_CONFIRM_MISMATCH));
        }
        let now = self.deps.clock.now();
        self.steps
            .update(space_id, move |steps| {
                steps.delete.get_or_insert(now);
            })
            .await?;
        self.step_ended(space_id, &mut ReconcileReport::default()).await;
        Ok(())
    }

    /// Take an ended space off the list. Fails with `space_sync_pending` until its content is gone from this device.
    pub async fn dismiss(&self, space_id: &str) -> Result<(), DomainError> {
        let _guard = self.locks.space(space_id).await;
        let row = self.row(space_id).await?;
        if is_mounted(row.state) {
            return Err(DomainError::validation_failed(
                "Only a space that ended can be dismissed",
                details! {"space_id" => space_id},
            ));
        }
        if self.deps.cleanup.needs_cleanup(space_id).await? {
            return Err(DomainError::new(
                SPACE_SYNC_PENDING,
                "This space is still being removed from the device",
                details! {"reason" => "cleanup"},
            ));
        }
        self.deps.spaces.delete(space_id).await
    }

    /// Delete what ended spaces left on this device; `true` once nothing is left. The caller stops the sync loops of
    /// spaces that are no longer mounted first: a cycle under way could write rows again. A space something else is
    /// still busy with waits for the next time.
    pub async fn purge_ended(&self) -> Result<bool, DomainError> {
        let mut clean = true;
        for row in self.deps.spaces.list().await? {
            if row.kind != SpaceKind::Shared || is_mounted(row.state) {
                continue;
            }
            if !self.deps.cleanup.needs_cleanup(&row.space_id).await? {
                continue;
            }
            let Some(_guard) = self.locks.try_space(&row.space_id).await else {
                clean = false;
                continue;
            };
            // Joined again since the list was read.
            let mounted = self.deps.spaces.get(&row.space_id).await?;
            if mounted.is_some_and(|row| is_mounted(row.state)) {
                continue;
            }
            if let Err(error) = self.purge_space(&row.space_id).await {
                tracing::warn!(
                    "Removing an ended shared space from this device will be tried again ({})",
                    error.code
                );
                clean = false;
            }
        }
        Ok(clean)
    }

    async fn purge_space(&self, space_id: &str) -> Result<(), DomainError> {
        // Again: the engine and personal sync unmount without going through it, and a crash between the row and the
        // keys leaves the keys. The other devices learn it from the tombstone, which needs what is about to go.
        self.end_space(space_id, SpaceEndReason::Left).await?;
        self.deps.cleanup.purge(space_id).await
    }

    /// This device was removed from the personal vault: no space key and no invitation secret stays on it. Works
    /// with the vault closed. Everything is tried even when something fails, and what fails is tried again by
    /// [`SharedSpaces::reconcile`].
    pub async fn forget_all(&self) -> Result<(), DomainError> {
        // Before waiting for the operations under way, which may take long: the reconciler comes back if this ends here.
        if let Err(error) = self.deps.state.set_value(SPACE_FORGET_PENDING, "1").await {
            tracing::warn!("Could not note yet that the space keys have to go ({})", error.code);
        }
        let _alone = self.locks.alone().await;
        // Again: a pass may have done its part, and cleared it, while this one waited.
        let noted = self.deps.state.set_value(SPACE_FORGET_PENDING, "1").await;
        self.forget_every_key().await?;
        noted?;
        self.deps.state.delete_value(SPACE_FORGET_PENDING).await
    }

    /// Deletes every key it can name, and fails with the first thing that went wrong.
    async fn forget_every_key(&self) -> Result<(), DomainError> {
        let mut names = BTreeSet::new();
        let mut failed: Option<DomainError> = None;
        let mut space_ids: BTreeSet<String> = BTreeSet::new();
        match self.deps.spaces.list().await {
            Ok(rows) => space_ids.extend(
                rows.into_iter()
                    .filter(|row| row.kind == SpaceKind::Shared)
                    .map(|row| row.space_id),
            ),
            Err(error) => failed = Some(error),
        }
        // A creation under way has keys before it has a row.
        match self.steps.all().await {
            Ok(steps) => space_ids.extend(steps.into_keys()),
            Err(error) => failed = failed.or(Some(error)),
        }
        for space_id in &space_ids {
            names.insert(keyring_store_name(space_id));
            names.insert(member_store_name(space_id));
            names.insert(pending_store_name(space_id));
        }
        match self.deps.invites.invites(None).await {
            Ok(invites) => names.extend(invites.iter().map(|invite| invite_store_name(&invite.id))),
            Err(error) => failed = failed.or(Some(error)),
        }
        match self.deps.invites.joins().await {
            Ok(joins) => names.extend(joins.iter().map(|join| join_store_name(&join.id))),
            Err(error) => failed = failed.or(Some(error)),
        }
        for name in names {
            if let Err(error) = self.deps.key_store.delete(&name).await {
                failed = failed.or(Some(error));
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Carry on with [`SharedSpaces::forget_all`]. Returns whether this device is still out of the vault, where nothing
    /// else is to be done.
    pub(super) async fn finish_forgetting(&self, report: &mut ReconcileReport) -> Result<bool, DomainError> {
        if self.deps.state.get_value(SPACE_FORGET_PENDING).await?.is_none() {
            return Ok(false);
        }
        let _alone = self.locks.alone().await;
        if self.deps.state.get_value(SPACE_FORGET_PENDING).await?.is_none() {
            // `forget_all` just finished. Whether this device is back in a vault, the next pass sees.
            return Ok(true);
        }
        let back = self.deps.sessions.current(PERSONAL_SPACE_ID).await?.is_some()
            && self.deps.state.get_value(DEVICE_REMOVED).await?.is_none();
        if back {
            // Paired again: the keys here are this vault's now.
            self.deps.state.delete_value(SPACE_FORGET_PENDING).await?;
            return Ok(false);
        }
        match self.forget_every_key().await {
            Ok(()) => self.deps.state.delete_value(SPACE_FORGET_PENDING).await?,
            Err(error) => {
                tracing::warn!("Some keys of shared spaces are still on this device ({})", error.code);
                report.failed(PERSONAL_SPACE_ID, &error);
            }
        }
        Ok(true)
    }

    /// Carry on with leaving or deleting a space, or find out that this person lost access to it.
    pub(super) async fn step_ended(&self, space_id: &str, report: &mut ReconcileReport) {
        if let Err(error) = self.advance_end(space_id, report).await {
            tracing::info!("Ending a shared space will be tried again ({})", error.code);
            report.failed(space_id, &error);
        }
    }

    async fn advance_end(&self, space_id: &str, report: &mut ReconcileReport) -> Result<(), DomainError> {
        let row = self.row(space_id).await?;
        let steps = self.steps.get(space_id).await?;
        if !is_mounted(row.state) {
            if !steps.is_empty() {
                return self.end_space(space_id, SpaceEndReason::Left).await;
            }
            return Ok(());
        }
        let parts = self.parts(space_id)?;
        let is_owner = row.role == SpaceRole::Owner;
        let deleted = parts.state.get_value(SPACE_DELETED_AT).await?.is_some();
        if let Some(since) = steps.leave.filter(|_| !is_owner) {
            return self
                .finish_leave(&row, &parts, since, steps.leave_discards, report)
                .await;
        }
        // Any device of the owner finishes a deletion another one started.
        let deleting = match steps.delete {
            None if is_owner && deleted => {
                let now = self.deps.clock.now();
                self.steps
                    .update(space_id, move |steps| steps.delete = Some(now))
                    .await?;
                Some(now)
            }
            since => since,
        };
        if let Some(since) = deleting.filter(|_| is_owner) {
            return self.finish_delete(&row, &parts, since, report).await;
        }
        self.check_access(&row, &parts, deleted, report).await
    }

    async fn finish_leave(
        &self,
        row: &SpaceRow,
        parts: &SpaceParts,
        since: DateTime<Utc>,
        discard_pending: bool,
        report: &mut ReconcileReport,
    ) -> Result<(), DomainError> {
        let space_id = row.space_id.as_str();
        if let Some(context) = self.deps.sessions.current(space_id).await? {
            let me = self.deps.registry.member(space_id, context.account.user_id).await?;
            // Not admitted here yet: nobody would accept what this person signs, so nobody can be told.
            if let Some(me) = me {
                // Added after the person asked to leave: it goes first, however long it takes. Once the others know that
                // this person left they take nothing more from them, so an original added after that stays here, and the
                // space with it, until the person says to discard it.
                if !discard_pending && self.unsent(space_id, parts).await?.is_some() {
                    report.pending = true;
                    return self.request_sync(parts).await;
                }
                if me.left_at.is_none() && me.removed_at.is_none() {
                    let op = parts.writer.left_op(&context, since).await?;
                    parts.writer.record_ops(&context, &[op]).await?;
                }
                if !self.announced(parts, since).await? {
                    report.pending = true;
                    return self.request_sync(parts).await;
                }
            }
        }
        for channel_id in channels(row) {
            self.end_channel(self.deps.telegram.leave_channel(channel_id).await, since)?;
        }
        self.end_space(space_id, SpaceEndReason::Left).await
    }

    /// `space_uploads_pending` when this device holds something the space does not have yet. What this device has to say
    /// about the member registry (that this person left) is not theirs to lose.
    async fn unsent(&self, space_id: &str, parts: &SpaceParts) -> Result<Option<DomainError>, DomainError> {
        let uploads = self.deps.cleanup.pending_uploads(space_id).await?;
        let registry = pending_registry_ops(parts.outbox.as_ref()).await?.len() as i64;
        let changes = (parts.outbox.backlog(0).await?.count - registry).max(0);
        Ok((uploads + changes > 0).then(|| uploads_pending(uploads, changes)))
    }

    /// The person asked for this end. A channel Telegram does not list may only be missing from an incomplete list, so
    /// it is asked for again, but not for ever: by then the space's own row says it is over.
    fn end_channel(&self, result: Result<(), DomainError>, since: DateTime<Utc>) -> Result<(), DomainError> {
        match result {
            Err(error)
                if error.code == CHANNEL_NOT_LISTED
                    && self.deps.clock.now() - since >= Duration::hours(ANNOUNCE_HOURS) =>
            {
                Ok(())
            }
            result => result,
        }
    }

    async fn finish_delete(
        &self,
        row: &SpaceRow,
        parts: &SpaceParts,
        since: DateTime<Utc>,
        report: &mut ReconcileReport,
    ) -> Result<(), DomainError> {
        let space_id = row.space_id.as_str();
        if let Some(context) = self.deps.sessions.current(space_id).await? {
            if parts.state.get_value(SPACE_DELETED_AT).await?.is_none() {
                let op = parts.writer.delete_space_op(&context, since).await?;
                parts.writer.record_ops(&context, &[op]).await?;
            }
            if !self.announced(parts, since).await? {
                report.pending = true;
                return self.request_sync(parts).await;
            }
        }
        self.close_invites(space_id).await?;
        for channel_id in channels(row) {
            self.end_channel(self.deps.telegram.delete_channel(channel_id).await, since)?;
        }
        self.end_space(space_id, SpaceEndReason::Closed).await
    }

    /// Whether the others can read the last `member` or `space` op of this device, or never will: the space's sync is
    /// stopped by a key it lacks, its channels are gone, or it has been tried for a day.
    async fn announced(&self, parts: &SpaceParts, since: DateTime<Utc>) -> Result<bool, DomainError> {
        if self.registry_settled(parts).await? || self.deps.clock.now() - since >= Duration::hours(ANNOUNCE_HOURS) {
            return Ok(true);
        }
        if self.position(parts).await?.1.is_some() || epoch_gap(parts.state.as_ref()).await? {
            return Ok(true);
        }
        let error = self.loop_error(parts).await?;
        Ok(matches!(
            error.as_deref(),
            Some(SPACE_KEYS_UNREADABLE | SPACE_KEYS_MISSING_CODE)
        ))
    }

    /// Whether Telegram refuses both channels to this account. Asked only once the space's sync fails (or the owner
    /// closed the space). A channel that is merely not in the account's list proves nothing: `my_role` fails then, and
    /// the space stays here with its sync error.
    async fn check_access(
        &self,
        row: &SpaceRow,
        parts: &SpaceParts,
        deleted: bool,
        report: &mut ReconcileReport,
    ) -> Result<(), DomainError> {
        let held: Option<AccessFailures> = parts
            .state
            .get_value(SPACE_ACCESS_FAILURES)
            .await?
            .and_then(|text| serde_json::from_str(&text).ok());
        let failing = self.loop_error(parts).await?.as_deref() == Some(STORAGE_UNAVAILABLE);
        if !failing && !deleted {
            if held.is_some() {
                parts.state.delete_value(SPACE_ACCESS_FAILURES).await?;
            }
            self.meet_channels(row, parts).await;
            return Ok(());
        }
        report.pending = true;
        // Both, also when the first one answers: asking is what learns a stale access hash again, and the sync may be
        // failing for the other.
        let mut inside = false;
        let mut failed: Option<DomainError> = None;
        for channel_id in channels(row) {
            match self.deps.telegram.my_role(channel_id).await {
                Ok(role) => inside |= role != ChannelRole::None,
                // The owner signed that the space is over: no list has to confirm it.
                Err(error) if deleted && error.code == CHANNEL_NOT_LISTED => {}
                Err(error) => failed = failed.or(Some(error)),
            }
        }
        if inside {
            if held.is_some() {
                parts.state.delete_value(SPACE_ACCESS_FAILURES).await?;
            }
            return Ok(());
        }
        if let Some(error) = failed {
            return Err(error);
        }
        if deleted {
            return self.end_space(&row.space_id, SpaceEndReason::Closed).await;
        }
        let failures = AccessFailures::again(held, self.deps.clock.now());
        if failures.is_removal() {
            tracing::warn!("This account lost access to a shared space; it is removed from this device");
            return self.end_space(&row.space_id, SpaceEndReason::Removed).await;
        }
        let text = serde_json::to_string(&failures).map_err(|_| DomainError::integrity("space_access"))?;
        parts.state.set_value(SPACE_ACCESS_FAILURES, &text).await
    }

    /// Once per space, while everything works: later a channel can only be asked about by the name Telegram gives it
    /// now.
    async fn meet_channels(&self, row: &SpaceRow, parts: &SpaceParts) {
        if let Err(error) = self.try_meet_channels(row, parts).await {
            tracing::info!(
                "The channels of a shared space will be looked up again ({})",
                error.code
            );
        }
    }

    async fn try_meet_channels(&self, row: &SpaceRow, parts: &SpaceParts) -> Result<(), DomainError> {
        if parts.state.get_value(SPACE_CHANNELS_MET).await?.is_some() {
            return Ok(());
        }
        for channel_id in channels(row) {
            self.deps.telegram.my_role(channel_id).await?;
        }
        parts.state.set_value(SPACE_CHANNELS_MET, "1").await
    }

    /// Unmount a space (its keys go now, its content with [`SharedSpaces::purge_ended`]) and tell this person's other
    /// devices. A crash in between is finished by `purge_ended`. May be repeated: a space that ended already keeps the
    /// reason it ended for, whatever `reason` says.
    pub(super) async fn end_space(&self, space_id: &str, reason: SpaceEndReason) -> Result<(), DomainError> {
        self.close_invites(space_id).await?;
        match self.deps.sessions.unmount(space_id, reason).await {
            Err(error) if error.code != SPACE_NOT_FOUND => return Err(error),
            _ => {}
        }
        self.deps.membership.ensure_tombstone(space_id).await?;
        self.steps.clear(space_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::start;

    #[test]
    fn access_is_lost_after_three_refusals_spanning_ten_minutes() {
        let at = |minutes: i64| start() + Duration::minutes(minutes);
        let first = AccessFailures::again(None, at(0));
        // Checks right after each other are one refusal.
        let same = AccessFailures::again(Some(first.clone()), at(0) + Duration::seconds(5));
        assert_eq!(same, first);
        let second = AccessFailures::again(Some(first), at(4));
        let early = AccessFailures::again(Some(second.clone()), at(8));
        assert!(early.count == 3 && !early.is_removal());
        assert!(AccessFailures::again(Some(early), at(10)).is_removal());
        assert!(!second.is_removal() && AccessFailures::again(Some(second), at(11)).is_removal());
    }
}
