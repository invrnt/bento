//! Which space a request, a job or an import reads and writes (contract `api/shared-spaces-contract.md` § 3).
//!
//! The one place that turns a `space` or `space_id` value into mounted spaces and decides whether a space takes
//! changes. The library services ask it before they write, so the HTTP API, the worker, the CLI and the embedded
//! engine follow the same rules. The personal space never reaches the sessions: it costs nothing here.

use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::spaces::{ALL_SPACES, PERSONAL_SPACE_ID, SpaceKind, SpaceScope, require_same_space};
use bento_ports::spaces::SpaceSessionPort;

/// The shared spaces of this device, as [`SpaceAccess`] needs them.
#[async_trait]
pub trait SharedSpacesPort: Send + Sync {
    /// Ids of the mounted shared spaces.
    async fn mounted(&self) -> Result<Vec<String>, DomainError>;

    /// `Err(space_not_found | space_not_ready)` unless this device can send changes to the space.
    async fn require_open(&self, space_id: &str) -> Result<(), DomainError>;
}

#[async_trait]
impl<T: SpaceSessionPort> SharedSpacesPort for T {
    async fn mounted(&self) -> Result<Vec<String>, DomainError> {
        Ok(SpaceSessionPort::spaces(self)
            .await?
            .into_iter()
            .filter(|space| space.kind == SpaceKind::Shared)
            .map(|space| space.space_id)
            .collect())
    }

    async fn require_open(&self, space_id: &str) -> Result<(), DomainError> {
        SpaceSessionPort::require(self, space_id).await.map(|_| ())
    }
}

type SharedResolver = Arc<dyn Fn() -> Arc<dyn SharedSpacesPort> + Send + Sync>;

/// The default knows only the personal space.
#[derive(Clone, Default)]
pub struct SpaceAccess {
    shared: Option<SharedResolver>,
}

impl SpaceAccess {
    pub fn new(shared: Arc<dyn SharedSpacesPort>) -> Self {
        Self::lazy(move || shared.clone())
    }

    /// `shared` is only called when a request names a shared space or `all`.
    pub fn lazy(shared: impl Fn() -> Arc<dyn SharedSpacesPort> + Send + Sync + 'static) -> Self {
        Self {
            shared: Some(Arc::new(shared)),
        }
    }

    /// The scope of a `space` parameter: empty is the personal space, `all` only where the caller allows it. A space
    /// this device does not have mounted is `space_not_found`. Reading needs no keys: its content is already here.
    pub async fn scope(&self, value: Option<&str>, allow_all: bool) -> Result<SpaceScope, DomainError> {
        let asked = value.map(str::trim).unwrap_or_default();
        if allow_all && asked == ALL_SPACES {
            return Ok(SpaceScope::all(self.mounted_shared().await?));
        }
        if asked.is_empty() || asked == PERSONAL_SPACE_ID {
            return Ok(SpaceScope::default());
        }
        self.require_mounted(asked).await?;
        Ok(SpaceScope::one(asked))
    }

    /// `Err(space_not_found)` unless an item of `space_id`, found by its id, can be read: what is left of an ended
    /// space, or of any shared one while they are off, is as gone here as in the listings.
    pub async fn require_mounted(&self, space_id: &str) -> Result<(), DomainError> {
        if space_id == PERSONAL_SPACE_ID || self.mounted_shared().await?.iter().any(|mounted| mounted == space_id) {
            return Ok(());
        }
        Err(DomainError::space_not_found(space_id))
    }

    /// `Err(space_not_found | space_not_ready)` unless items of `space_id` can be changed on this device.
    pub async fn require_writable(&self, space_id: &str) -> Result<(), DomainError> {
        if space_id == PERSONAL_SPACE_ID {
            return Ok(());
        }
        match &self.shared {
            Some(shared) => shared().require_open(space_id).await,
            None => Err(DomainError::space_not_found(space_id)),
        }
    }

    /// The mounted shared spaces that take changes now. Costs nothing while there are none.
    pub async fn writable_shared(&self) -> Result<Vec<String>, DomainError> {
        let mut open = Vec::new();
        for space_id in self.mounted_shared().await? {
            if self.require_writable(&space_id).await.is_ok() {
                open.push(space_id);
            }
        }
        Ok(open)
    }

    /// The space of a new item: the one of its parent, and `requested` must agree; without a parent, `requested`
    /// (default: the personal space).
    pub async fn target(&self, requested: Option<&str>, parent_space: Option<&str>) -> Result<String, DomainError> {
        let named = requested.map(str::trim).filter(|value| !value.is_empty());
        let space_id = match (named, parent_space) {
            (None, Some(parent)) => parent.to_string(),
            (named, parent) => {
                let scope = self.scope(named, false).await?;
                if let Some(parent) = parent {
                    require_same_space(scope.id(), parent)?;
                }
                scope.id().to_string()
            }
        };
        self.require_writable(&space_id).await?;
        Ok(space_id)
    }

    /// The shared spaces of this device, also the ones that take no changes yet.
    pub async fn mounted_shared(&self) -> Result<Vec<String>, DomainError> {
        match &self.shared {
            Some(shared) => shared().mounted().await,
            None => Ok(Vec::new()),
        }
    }
}

impl std::fmt::Debug for SpaceAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpaceAccess")
            .field("shared", &self.shared.is_some())
            .finish()
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Shared spaces open on this device, and ones it has mounted without their keys.
    pub(crate) struct FixedSpaces {
        pub open: Vec<&'static str>,
        pub not_ready: Vec<&'static str>,
    }

    #[async_trait]
    impl SharedSpacesPort for FixedSpaces {
        async fn mounted(&self) -> Result<Vec<String>, DomainError> {
            Ok(self
                .open
                .iter()
                .chain(&self.not_ready)
                .map(|id| id.to_string())
                .collect())
        }

        async fn require_open(&self, space_id: &str) -> Result<(), DomainError> {
            if self.open.contains(&space_id) {
                return Ok(());
            }
            if self.not_ready.contains(&space_id) {
                return Err(DomainError::space_not_ready(space_id));
            }
            Err(DomainError::space_not_found(space_id))
        }
    }

    pub(crate) fn open_spaces(open: &[&'static str]) -> SpaceAccess {
        SpaceAccess::new(Arc::new(FixedSpaces {
            open: open.to_vec(),
            not_ready: vec!["spc_locked"],
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::open_spaces;
    use super::*;

    #[tokio::test]
    async fn without_shared_spaces_only_personal_resolves() {
        let access = SpaceAccess::default();
        for value in [None, Some(""), Some(" personal ")] {
            assert_eq!(access.scope(value, false).await.unwrap(), SpaceScope::default());
        }
        assert_eq!(access.scope(Some("all"), true).await.unwrap(), SpaceScope::default());
        for (value, allow_all) in [("all", false), ("spc_a", false), ("spc_a", true)] {
            let error = access.scope(Some(value), allow_all).await.unwrap_err();
            assert_eq!(error.code, "space_not_found");
        }
        assert_eq!(
            access.require_writable("spc_a").await.unwrap_err().code,
            "space_not_found"
        );
        assert!(access.require_writable(PERSONAL_SPACE_ID).await.is_ok());
    }

    #[tokio::test]
    async fn mounted_spaces_resolve_and_ended_ones_do_not() {
        let access = open_spaces(&["spc_a", "spc_b"]);
        assert_eq!(
            access.scope(Some("spc_a"), false).await.unwrap(),
            SpaceScope::one("spc_a")
        );
        assert_eq!(
            access.scope(Some("all"), true).await.unwrap().spaces(),
            ["personal", "spc_a", "spc_b", "spc_locked"]
        );
        assert_eq!(
            access.scope(Some("spc_gone"), false).await.unwrap_err().code,
            "space_not_found"
        );
        // Its items can be read, but nothing can be sent.
        assert!(access.scope(Some("spc_locked"), false).await.is_ok());
        for readable in ["personal", "spc_a", "spc_locked"] {
            assert!(access.require_mounted(readable).await.is_ok(), "{readable}");
        }
        assert_eq!(
            access.require_mounted("spc_gone").await.unwrap_err().code,
            "space_not_found"
        );
        assert_eq!(
            access.require_writable("spc_locked").await.unwrap_err().code,
            "space_not_ready"
        );
    }

    #[tokio::test]
    async fn the_parent_decides_the_space_of_a_new_item() {
        let access = open_spaces(&["spc_a", "spc_b"]);
        assert_eq!(access.target(None, None).await.unwrap(), "personal");
        assert_eq!(access.target(None, Some("spc_a")).await.unwrap(), "spc_a");
        assert_eq!(access.target(Some("spc_a"), None).await.unwrap(), "spc_a");
        assert_eq!(access.target(Some("spc_a"), Some("spc_a")).await.unwrap(), "spc_a");
        for (requested, parent) in [("spc_b", "spc_a"), ("personal", "spc_a"), ("spc_a", "personal")] {
            let error = access.target(Some(requested), Some(parent)).await.unwrap_err();
            assert_eq!(error.code, "space_mismatch");
        }
        assert_eq!(
            access.target(None, Some("spc_gone")).await.unwrap_err().code,
            "space_not_found"
        );
        assert_eq!(
            access.target(Some("all"), None).await.unwrap_err().code,
            "space_not_found"
        );
    }
}
