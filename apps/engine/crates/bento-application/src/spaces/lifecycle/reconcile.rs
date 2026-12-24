//! Carrying on with everything under way, and what the clients show of each space.

use std::collections::BTreeSet;

use bento_domain::errors::DomainError;
use bento_domain::space_invites::SpaceOverview;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind, SpaceRole, SpaceRow};
use bento_domain::sync::{SyncState, SyncStatus};
use bento_domain::sync_state::BOOTSTRAP;

use super::steps::SpaceSteps;
use super::{ReconcileReport, SharedSpaces, SpaceParts, is_mounted};
use crate::sync::shared::{SPACE_KEYS_MISSING_CODE, SPACE_KEYS_UNREADABLE};
use crate::sync::state::SyncStateValues;
use crate::sync::status::{SyncStatusService, bootstrap_progress};

impl SharedSpaces {
    /// One pass over every space, invitation and join. Nothing is asked of Telegram unless something is under way, and
    /// a failure never keeps the others from going on: it is noted in the report and tried again on the next pass.
    /// Fails only when this device's own storage does.
    pub async fn reconcile(&self) -> Result<ReconcileReport, DomainError> {
        let _guard = self.locked().await;
        let mut report = ReconcileReport::default();
        if self.finish_forgetting(&mut report).await? {
            return Ok(report);
        }
        if self.deps.sessions.current(PERSONAL_SPACE_ID).await?.is_none() {
            return Ok(report);
        }
        if let Err(error) = self.deps.membership.republish_if_needed().await {
            tracing::info!(
                "Publishing the shared spaces again will be tried again ({})",
                error.code
            );
            report.failed(PERSONAL_SPACE_ID, &error);
        }
        for (space_id, steps) in self.steps.all().await? {
            let Some(create) = steps.create.filter(|_| steps.delete.is_none()) else {
                continue;
            };
            if let Err(error) = self.step_create(&space_id, &create).await {
                tracing::info!("Creating a shared space will be tried again ({})", error.code);
                report.failed(&space_id, &error);
            }
        }
        let mut known = BTreeSet::new();
        for row in self.deps.spaces.list().await? {
            if row.kind != SpaceKind::Shared {
                continue;
            }
            let space_id = row.space_id.as_str();
            known.insert(row.space_id.clone());
            self.step_ended(space_id, &mut report).await;
            // Ended just now, or being left or deleted: nothing else matters there any more.
            let mounted = self
                .deps
                .spaces
                .get(space_id)
                .await?
                .is_some_and(|row| is_mounted(row.state));
            let steps = self.steps.get(space_id).await?;
            if !mounted || steps.leave.is_some() || steps.delete.is_some() {
                continue;
            }
            self.step_members(space_id, &mut report).await;
            if row.role == SpaceRole::Owner
                && let Err(error) = self.step_invites(space_id, &mut report).await
            {
                report.failed(space_id, &error);
            }
            // An invitation may have ended in a removal.
            report.pending |= !self.steps.get(space_id).await?.removals.is_empty();
        }
        if let Err(error) = self.step_joins(&mut report).await {
            report.failed("joins", &error);
        }
        for (space_id, steps) in self.steps.all().await? {
            if steps.create.is_none() && !known.contains(&space_id) {
                self.steps.clear(&space_id).await?;
            }
        }
        if let Err(error) = self.step_notes().await {
            tracing::info!("The notes of shared spaces were not written ({})", error.code);
        }
        Ok(report)
    }

    /// The shared spaces of this device, also those that ended and were not dismissed.
    pub async fn overview(&self) -> Result<Vec<SpaceOverview>, DomainError> {
        let all = self.steps.all().await?;
        let mut out = Vec::new();
        for row in self.deps.spaces.list().await? {
            if row.kind == SpaceKind::Shared {
                let steps = all.get(&row.space_id).cloned().unwrap_or_default();
                out.push(self.overview_of(&row, &steps).await?);
            }
        }
        Ok(out)
    }

    pub async fn space(&self, space_id: &str) -> Result<SpaceOverview, DomainError> {
        let row = self.row(space_id).await?;
        self.overview_of(&row, &self.steps.get(space_id).await?).await
    }

    async fn overview_of(&self, row: &SpaceRow, steps: &SpaceSteps) -> Result<SpaceOverview, DomainError> {
        let members = self.deps.registry.members(&row.space_id, false).await?;
        let note = self.notes.all().await?.remove(&row.space_id).unwrap_or_default();
        let mounted = is_mounted(row.state);
        let (mut sync_error, mut bootstrap, mut repair) = (None, None, None);
        if mounted {
            let parts = self.parts(&row.space_id)?;
            sync_error = self.shown_error(&parts, note.unreadable_since.is_some()).await?;
            if row.role == SpaceRole::Owner {
                repair = self.repair_forecast(&row.space_id, &parts).await?;
            }
            bootstrap = bootstrap_progress(
                SyncStateValues::new(parts.state.clone())
                    .get_json(BOOTSTRAP)
                    .await?
                    .as_ref(),
            );
        }
        let owner_name = self.owner_name(row).await?.or(note.owner_name);
        let pending_requests = if mounted && row.role == SpaceRole::Owner {
            self.pending_requests(&row.space_id).await?
        } else {
            0
        };
        Ok(SpaceOverview {
            info: row.info(),
            created_at: row.created_at,
            joined_at: row.joined_at,
            ended_at: row.ended_at,
            notify: row.notify,
            owner_user_id: row.owner_user_id,
            owner_name,
            usage: self.deps.spaces.usage(&row.space_id).await?,
            bootstrap,
            pending_requests,
            members: members.len() as i64,
            pending_removals: steps.removals.iter().map(|removal| removal.user_id).collect(),
            leaving: steps.leave.is_some(),
            deleting: steps.delete.is_some(),
            repairing: steps.repair.is_some(),
            sync_error,
            repair,
        })
    }

    /// The error of a space as people see it. The loop reports none while it tries again, but keys it cannot read or
    /// does not have are still not there then.
    async fn shown_error(&self, parts: &SpaceParts, unreadable: bool) -> Result<Option<String>, DomainError> {
        let (state, error) = self.loop_report(parts).await?;
        if error.is_some() {
            return Ok(error);
        }
        if self.position(parts).await?.1.is_some() {
            return Ok(Some(SPACE_KEYS_MISSING_CODE.to_string()));
        }
        let waiting = unreadable && state == Some(SyncState::Syncing);
        Ok(waiting.then(|| SPACE_KEYS_UNREADABLE.to_string()))
    }

    /// The sync state of every mounted shared space, in listing order.
    pub async fn sync_statuses(&self) -> Result<Vec<(String, SyncStatus)>, DomainError> {
        let mut out = Vec::new();
        for row in self.deps.spaces.list().await? {
            if row.kind == SpaceKind::Shared && is_mounted(row.state) {
                let parts = self.parts(&row.space_id)?;
                let service = SyncStatusService::new(true, parts.state, parts.outbox, self.deps.clock.clone());
                out.push((row.space_id, service.status().await?));
            }
        }
        Ok(out)
    }

    /// Ask the sync loop of a mounted space for a cycle now.
    pub async fn sync_now(&self, space_id: &str) -> Result<(), DomainError> {
        self.deps.sessions.require(space_id).await?;
        self.request_sync(&self.parts(space_id)?).await
    }
}
