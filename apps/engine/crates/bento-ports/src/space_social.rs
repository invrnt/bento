//! Likes and comments of shared spaces (design `space-reactions-comments.md`).

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::space_social::{SocialApplied, SocialOp, SpaceComment};

/// Who signed a document, and who organizes the space it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocialSigner {
    pub user_id: i64,
    pub owner_user_id: i64,
}

#[async_trait]
pub trait SpaceSocialPort: Send + Sync {
    /// Apply `ops` signed by `signer`, in order and in one transaction, under the rules of
    /// `bento_domain::space_social`. `message_id` is the Sync message that carried them.
    async fn apply(
        &self,
        space_id: &str,
        signer: SocialSigner,
        message_id: i64,
        ops: &[SocialOp],
    ) -> Result<SocialApplied, DomainError>;

    /// An op of this person: applied here at once, and kept in the outbox until a `.bsoc` document carries it.
    /// `false` when the rules refuse it (nothing is written).
    async fn record_local(&self, space_id: &str, signer: SocialSigner, op: &SocialOp) -> Result<bool, DomainError>;

    /// The oldest ops of the outbox, at most `limit`, with their sequence numbers.
    async fn pending(&self, space_id: &str, limit: usize) -> Result<Vec<(i64, SocialOp)>, DomainError>;

    async fn remove_pending(&self, seqs: &[i64]) -> Result<(), DomainError>;

    async fn comment(&self, space_id: &str, comment_id: &str) -> Result<Option<SpaceComment>, DomainError>;

    /// The comments of an item in channel order (posted ones by message, then this device's own unposted ones).
    async fn comments(&self, space_id: &str, asset_id: &str) -> Result<Vec<SpaceComment>, DomainError>;

    /// Who likes an item.
    async fn likes(&self, space_id: &str, asset_id: &str) -> Result<Vec<i64>, DomainError>;

    /// Every like and posted comment of the space as the owner's snapshot carries them (`"social"`). Rows only in this
    /// device's outbox are left out.
    async fn export(&self, space_id: &str) -> Result<serde_json::Value, DomainError>;

    /// Merge what an owner's snapshot carries (already checked as the owner's) under the same rules as ops: the later
    /// clock wins, a delete wins over an edit. Returns the rows taken; an unreadable item is dropped alone.
    async fn import(&self, space_id: &str, social: &serde_json::Value) -> Result<usize, DomainError>;

    /// Whether `asset_id` is an item of `space_id` that is not in the trash (likes and comments go only there).
    async fn is_live_item(&self, space_id: &str, asset_id: &str) -> Result<bool, DomainError>;
}
