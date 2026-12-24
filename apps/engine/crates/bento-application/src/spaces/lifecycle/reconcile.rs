//! Carrying on with everything under way, and what the clients show of each space.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bento_domain::errors::DomainError;
use bento_domain::space_invites::SpaceOverview;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind, SpaceRole, SpaceRow};
use bento_domain::sync::{SyncState, SyncStatus};
use bento_domain::sync_state::{BOOTSTRAP, DEVICE_REMOVED, SPACE_FORGET_PENDING};
use tokio::task::JoinSet;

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
        let _pass = self.locks.passes.lock().await;
        let mut report = ReconcileReport::default();
        if self.finish_forgetting(&mut report).await? {
            return Ok(report);
        }
        let guard = self.locks.shared().await;
        if !self.may_go_on().await? {
            return Ok(report);
        }
        if let Err(error) = self.deps.membership.republish_if_needed().await {
            tracing::info!(
                "Publishing the shared spaces again will be tried again ({})",
                error.code
            );
            report.failed(PERSONAL_SPACE_ID, &error);
        }
        let spaces = self.spaces_under_way().await?;
        // Not while waiting for the spaces: they take it too, and forgetting would wait for both.
        drop(guard);
        self.step_spaces(spaces, &mut report).await;
        let _guard = self.locks.shared().await;
        if !self.may_go_on().await? {
            return Ok(report);
        }
        if let Err(error) = self.step_notes().await {
            tracing::info!("The notes of shared spaces were not written ({})", error.code);
        }
        Ok(report)
    }

    /// Whether this device is still in the vault. Asked again after waiting for anything.
    async fn may_go_on(&self) -> Result<bool, DomainError> {
        Ok(self.deps.state.get_value(SPACE_FORGET_PENDING).await?.is_none()
            && self.deps.state.get_value(DEVICE_REMOVED).await?.is_none()
            && self.deps.sessions.current(PERSONAL_SPACE_ID).await?.is_some())
    }

    /// Every space with something to look at: those this device knows, and those only a creation, a join or a leftover
    /// step names.
    async fn spaces_under_way(&self) -> Result<BTreeSet<String>, DomainError> {
        let mut spaces: BTreeSet<String> = self.steps.all().await?.into_keys().collect();
        spaces.extend(self.deps.invites.joins().await?.into_iter().map(|join| join.space_id));
        let rows = self.deps.spaces.list().await?.into_iter();
        spaces.extend(rows.filter(|row| row.kind == SpaceKind::Shared).map(|row| row.space_id));
        Ok(spaces)
    }

    /// All the spaces at once, each on a task of its own. Those that take longer than `patience` go on by themselves,
    /// and later passes leave them alone until they end; they also outlive the worker's `stop`, until the process ends.
    /// Dropping this ends the others wherever they are: every step can be repeated.
    async fn step_spaces(&self, spaces: BTreeSet<String>, report: &mut ReconcileReport) {
        let mut tasks = JoinSet::new();
        let mut names = HashMap::new();
        for space_id in spaces {
            let service = self.clone();
            let name = space_id.clone();
            let task = tasks.spawn(async move { service.step_space(&space_id).await });
            names.insert(task.id(), name);
        }
        let deadline = tokio::time::Instant::now() + self.patience;
        let mut finished: BTreeMap<String, ReconcileReport> = BTreeMap::new();
        while !tasks.is_empty() {
            let Ok(next) = tokio::time::timeout_at(deadline, tasks.join_next_with_id()).await else {
                tracing::info!("Work on {} shared spaces goes on by itself", tasks.len());
                tasks.detach_all();
                report.pending = true;
                break;
            };
            match next {
                Some(Ok((id, done))) => {
                    if let Some(space_id) = names.remove(&id) {
                        finished.insert(space_id, done);
                    }
                }
                // One space that breaks does not keep the others from going on.
                Some(Err(error)) => {
                    if let Some(space_id) = names.remove(&error.id()) {
                        tracing::warn!("Work on a shared space panicked");
                        let mut failed = ReconcileReport::default();
                        failed.failed(
                            &space_id,
                            &DomainError::simple("internal_error", "A shared space task panicked"),
                        );
                        finished.insert(space_id, failed);
                    }
                }
                None => break,
            }
        }
        for done in finished.into_values() {
            report.pending |= done.pending;
            report.failures.extend(done.failures);
        }
    }

    /// Carry on with everything of one space. Its lock is let go between the parts, so that what a person asks for
    /// waits for one of them at most; each reads what it decides on again.
    async fn step_space(&self, space_id: &str) -> ReconcileReport {
        let mut report = ReconcileReport::default();
        if let Err(error) = self.advance_space(space_id, &mut report).await {
            // Here too: nobody reads the report of one that goes on by itself.
            tracing::warn!("Work on a shared space will be tried again ({})", error.code);
            report.failed(space_id, &error);
        }
        report
    }

    async fn advance_space(&self, space_id: &str, report: &mut ReconcileReport) -> Result<(), DomainError> {
        let Some(guard) = self.locks.try_space(space_id).await else {
            // Somebody else is at it.
            report.pending = true;
            return Ok(());
        };
        if !self.may_go_on().await? {
            return Ok(());
        }
        let steps = self.steps.get(space_id).await?;
        if let Some(create) = steps.create.as_ref().filter(|_| steps.delete.is_none())
            && let Err(error) = self.step_create(space_id, create).await
        {
            tracing::info!("Creating a shared space will be tried again ({})", error.code);
            report.failed(space_id, &error);
        }
        if self.deps.spaces.get(space_id).await?.is_some() {
            self.step_ended(space_id, report).await;
        } else if steps.create.is_none() {
            self.steps.clear(space_id).await?;
        }
        drop(guard);

        let guard = self.locks.space(space_id).await;
        if let Some(row) = self.active_row(space_id).await? {
            self.step_members(space_id, report).await;
            drop(guard);
            let _guard = self.locks.space(space_id).await;
            if row.role == SpaceRole::Owner
                && self.active_row(space_id).await?.is_some()
                && let Err(error) = self.step_invites(space_id, report).await
            {
                report.failed(space_id, &error);
            }
            // An invitation may have ended in a removal.
            report.pending |= !self.steps.get(space_id).await?.removals.is_empty();
        } else {
            drop(guard);
        }

        let _guard = self.locks.space(space_id).await;
        if self.may_go_on().await? {
            self.step_joins(space_id, report).await?;
        }
        Ok(())
    }

    /// The row of a mounted space. `None` when it ended, or is being left or deleted: nothing else matters there any
    /// more.
    async fn active_row(&self, space_id: &str) -> Result<Option<SpaceRow>, DomainError> {
        if !self.may_go_on().await? {
            return Ok(None);
        }
        let row = self.deps.spaces.get(space_id).await?;
        let steps = self.steps.get(space_id).await?;
        Ok(row.filter(|row| is_mounted(row.state) && steps.leave.is_none() && steps.delete.is_none()))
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

    /// Ask the sync loop of a mounted space for a cycle now, and the next pass to look for whoever is on the way in
    /// however long it was going to wait.
    pub async fn sync_now(&self, space_id: &str) -> Result<(), DomainError> {
        self.deps.sessions.require(space_id).await?;
        self.locks.hurried.lock().insert(space_id.to_string());
        self.request_sync(&self.parts(space_id)?).await
    }
}
