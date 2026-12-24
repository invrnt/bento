//! The spaces of this person as the clients list them: the personal one, always, and the shared ones while shared
//! spaces are on.

use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_domain::space_invites::SpaceOverview;
use bento_domain::spaces::{MAX_SHARED_SPACES, PERSONAL_SPACE_ID};
use bento_ports::spaces::SpaceRepositoryPort;
use bento_ports::sync::SyncStatusProviderPort;

use super::lifecycle::SharedSpaces;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceListing {
    /// Personal first, then by `joined_at`.
    pub items: Vec<SpaceOverview>,
    pub limit: i64,
    pub can_create: bool,
    /// Whether shared spaces are on here. While they are off the listing looks like one without shared spaces.
    pub enabled: bool,
}

/// What a client changes in a space; `None` leaves it as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceChanges {
    pub name: Option<String>,
    pub color: Option<String>,
    pub notify: Option<bool>,
}

pub struct SpaceDirectory {
    spaces: Arc<dyn SpaceRepositoryPort>,
    /// The personal space's sync; `None` for a local library.
    sync: Option<Arc<dyn SyncStatusProviderPort>>,
    shared: Option<Arc<SharedSpaces>>,
}

impl SpaceDirectory {
    pub fn new(
        spaces: Arc<dyn SpaceRepositoryPort>,
        sync: Option<Arc<dyn SyncStatusProviderPort>>,
        shared: Option<Arc<SharedSpaces>>,
    ) -> Self {
        Self { spaces, sync, shared }
    }

    pub async fn list(&self) -> Result<SpaceListing, DomainError> {
        let mut items = vec![self.personal().await?];
        let mut can_create = false;
        if let Some(shared) = &self.shared {
            items.extend(shared.overview().await?);
            can_create = shared.can_create().await?;
        }
        Ok(SpaceListing {
            items,
            limit: MAX_SHARED_SPACES,
            can_create,
            enabled: self.shared.is_some(),
        })
    }

    pub async fn space(&self, space_id: &str) -> Result<SpaceOverview, DomainError> {
        if space_id == PERSONAL_SPACE_ID {
            return self.personal().await;
        }
        match &self.shared {
            Some(shared) => shared.space(space_id).await,
            None => Err(DomainError::space_not_found(space_id)),
        }
    }

    async fn personal(&self) -> Result<SpaceOverview, DomainError> {
        let row = self
            .spaces
            .get(PERSONAL_SPACE_ID)
            .await?
            .ok_or_else(|| DomainError::space_not_found(PERSONAL_SPACE_ID))?;
        let status = match &self.sync {
            Some(sync) => match sync.status().await {
                Ok(status) => Some(status),
                Err(error) => {
                    tracing::debug!("The personal space is listed without its sync state ({})", error.code);
                    None
                }
            },
            None => None,
        };
        let (bootstrap, sync_error) = status.map_or((None, None), |status| (status.bootstrap, status.error_code));
        Ok(SpaceOverview {
            info: row.info(),
            created_at: row.created_at,
            joined_at: row.joined_at.or(Some(row.created_at)),
            ended_at: None,
            notify: row.notify,
            owner_user_id: None,
            owner_name: None,
            usage: self.spaces.usage(PERSONAL_SPACE_ID).await?,
            bootstrap,
            pending_requests: 0,
            members: 1,
            pending_removals: Vec::new(),
            leaving: false,
            deleting: false,
            repairing: false,
            sync_error,
            repair: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spaces::test_support::MemorySpaces;
    use bento_domain::spaces::{SpaceKind, SpaceRole, SpaceRow, SpaceState};

    #[tokio::test]
    async fn without_shared_spaces_only_the_personal_one_is_listed() {
        let spaces = Arc::new(MemorySpaces::default());
        let created_at = crate::sync::test_support::start();
        spaces
            .upsert(&SpaceRow {
                space_id: PERSONAL_SPACE_ID.into(),
                kind: SpaceKind::Personal,
                name: None,
                color: None,
                role: SpaceRole::Owner,
                owner_user_id: None,
                files_channel_id: None,
                sync_channel_id: None,
                state: SpaceState::Active,
                created_at,
                joined_at: None,
                ended_at: None,
                notify: true,
            })
            .await
            .unwrap();
        let directory = SpaceDirectory::new(spaces, None, None);
        let listing = directory.list().await.unwrap();
        assert_eq!(listing.items.len(), 1);
        assert_eq!(listing.items[0].info.space_id, PERSONAL_SPACE_ID);
        assert_eq!(listing.items[0].joined_at, Some(created_at));
        assert!(!listing.can_create && !listing.enabled);
        assert_eq!(directory.space("spc_x").await.unwrap_err().code, "space_not_found");
    }
}
