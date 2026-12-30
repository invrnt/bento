//! What a person does with likes and comments in a shared space (design `space-reactions-comments.md`). Every change is
//! applied on this device at once, waits in the social outbox, and the space's sync loop posts it as a `.bsoc` document.

use std::sync::Arc;

use serde_json::Value;

use bento_domain::errors::{DomainError, ErrorDetails};
use bento_domain::space_social::{
    SocialOp, SpaceComment, comment_id, comment_text, may_delete_comment, may_edit_comment,
};
use bento_domain::sync_state::{SPACE_SOCIAL_READERS, SPACE_SOCIAL_SENT, SPACE_SYNC_REQUESTED_AT};
use bento_domain::vault::isoformat;
use bento_ports::repositories::ClockPort;
use bento_ports::space_social::{SocialSigner, SpaceSocialPort};
use bento_ports::spaces::{SpaceRegistryPort, SpaceSessionPort};
use bento_ports::sync::HlcSourcePort;

use crate::spaces::lifecycle::SpacePartsPort;
use crate::sync::social::{MAX_COMMENTS_PER_DAY, MAX_LIKES_PER_DAY};

pub const SPACE_COMMENT_NOT_FOUND: &str = "space_comment_not_found";
pub const SPACE_COMMENT_NOT_ALLOWED: &str = "space_comment_not_allowed";
pub const SPACE_SOCIAL_LIMIT: &str = "space_social_limit";

/// Likes and comments of one item, as this device knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocialView {
    pub space_id: String,
    pub asset_id: String,
    /// This person.
    pub me: i64,
    pub owner_user_id: i64,
    /// Who likes it.
    pub likes: Vec<i64>,
    /// In channel order; this device's unposted ones last.
    pub comments: Vec<SpaceComment>,
    /// Active members not known to read likes and comments yet (they may run an older version).
    pub not_reading: Vec<i64>,
}

impl SocialView {
    pub fn may_edit(&self, comment: &SpaceComment) -> bool {
        !comment.is_deleted() && may_edit_comment(comment.author_user_id, self.me)
    }

    pub fn may_delete(&self, comment: &SpaceComment) -> bool {
        !comment.is_deleted() && may_delete_comment(comment.author_user_id, self.me, self.owner_user_id)
    }
}

#[derive(Clone)]
pub struct SpaceSocialDeps {
    pub social: Arc<dyn SpaceSocialPort>,
    pub sessions: Arc<dyn SpaceSessionPort>,
    pub registry: Arc<dyn SpaceRegistryPort>,
    pub parts: Arc<dyn SpacePartsPort>,
    pub hlc: Arc<dyn HlcSourcePort>,
    pub clock: Arc<dyn ClockPort>,
}

#[derive(Clone)]
pub struct SpaceSocial {
    deps: SpaceSocialDeps,
}

fn comment_error(code: &str, message: &str, comment_id: &str) -> DomainError {
    let mut details = ErrorDetails::new();
    details.insert("comment_id".into(), Value::from(comment_id));
    DomainError::new(code, message, details)
}

fn text_error() -> DomainError {
    DomainError::validation_failed(
        "A comment has 1 to 2,000 characters and no control characters but line breaks",
        None,
    )
}

impl SpaceSocial {
    pub fn new(deps: SpaceSocialDeps) -> Self {
        Self { deps }
    }

    /// This person and the organizer of a mounted shared space.
    async fn signer(&self, space_id: &str) -> Result<SocialSigner, DomainError> {
        let context = self.deps.sessions.require(space_id).await?;
        let member = context
            .member
            .as_ref()
            .ok_or_else(|| DomainError::space_not_found(space_id))?;
        let registry = self.deps.registry.registry(space_id).await?;
        Ok(SocialSigner {
            user_id: member.user_id(),
            owner_user_id: registry.owner_user_id,
        })
    }

    async fn require_item(&self, space_id: &str, asset_id: &str) -> Result<(), DomainError> {
        if self.deps.social.is_live_item(space_id, asset_id).await? {
            Ok(())
        } else {
            Err(DomainError::asset_not_found(asset_id))
        }
    }

    async fn require_comment(&self, space_id: &str, id: &str) -> Result<SpaceComment, DomainError> {
        self.deps
            .social
            .comment(space_id, id)
            .await?
            .filter(|comment| !comment.is_deleted())
            .ok_or_else(|| comment_error(SPACE_COMMENT_NOT_FOUND, "There is no such comment", id))
    }

    async fn record(&self, space_id: &str, signer: SocialSigner, op: SocialOp) -> Result<(), DomainError> {
        let parts = self.deps.parts.parts(space_id)?;
        // The others drop what a person posts past the daily limits, so this device stops there first.
        let counted = match op {
            SocialOp::Comment { .. } => Some(("comments", MAX_COMMENTS_PER_DAY)),
            SocialOp::Like { .. } => Some(("likes", MAX_LIKES_PER_DAY)),
            SocialOp::CommentEdit { .. } | SocialOp::CommentDelete { .. } => None,
        };
        let day = self.deps.clock.now().format("%Y-%m-%d").to_string();
        let mut sent = parts
            .state
            .get_value(SPACE_SOCIAL_SENT)
            .await?
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(|sent| sent.get("day").and_then(Value::as_str) == Some(day.as_str()))
            .unwrap_or_else(|| serde_json::json!({"day": day}));
        if let Some((kind, limit)) = counted {
            let count = sent.get(kind).and_then(Value::as_i64).unwrap_or(0);
            if count >= limit {
                let mut details = ErrorDetails::new();
                details.insert("limit".into(), Value::from(limit));
                return Err(DomainError::new(
                    SPACE_SOCIAL_LIMIT,
                    "That is today's limit of likes or comments in this space",
                    details,
                ));
            }
            sent[kind] = Value::from(count + 1);
        }
        if !self.deps.social.record_local(space_id, signer, &op).await? {
            return Err(comment_error(
                SPACE_COMMENT_NOT_ALLOWED,
                "Only its author may edit a comment, and only its author or the organizer delete it",
                "",
            ));
        }
        if counted.is_some() {
            parts.state.set_value(SPACE_SOCIAL_SENT, &sent.to_string()).await?;
        }
        // The space's loop posts it on its next cycle; this asks for that cycle now.
        let now = isoformat(&self.deps.clock.now());
        parts.state.set_value(SPACE_SYNC_REQUESTED_AT, &now).await
    }

    pub async fn view(&self, space_id: &str, asset_id: &str) -> Result<SocialView, DomainError> {
        let signer = self.signer(space_id).await?;
        self.require_item(space_id, asset_id).await?;
        let registry = self.deps.registry.registry(space_id).await?;
        let parts = self.deps.parts.parts(space_id)?;
        let readers: Vec<i64> = match parts.state.get_value(SPACE_SOCIAL_READERS).await? {
            Some(text) => serde_json::from_str::<Vec<i64>>(&text).unwrap_or_default(),
            None => Vec::new(),
        };
        let not_reading = registry
            .active_members()
            .map(|member| member.user_id)
            .filter(|user_id| *user_id != signer.user_id && !readers.contains(user_id))
            .collect();
        Ok(SocialView {
            space_id: space_id.to_string(),
            asset_id: asset_id.to_string(),
            me: signer.user_id,
            owner_user_id: signer.owner_user_id,
            likes: self.deps.social.likes(space_id, asset_id).await?,
            comments: self.deps.social.comments(space_id, asset_id).await?,
            not_reading,
        })
    }

    pub async fn set_like(&self, space_id: &str, asset_id: &str, on: bool) -> Result<SocialView, DomainError> {
        let signer = self.signer(space_id).await?;
        self.require_item(space_id, asset_id).await?;
        let liked = self
            .deps
            .social
            .likes(space_id, asset_id)
            .await?
            .contains(&signer.user_id);
        if liked != on {
            let op = SocialOp::Like {
                asset_id: asset_id.to_string(),
                on,
                hlc: self.deps.hlc.next().await?,
            };
            self.record(space_id, signer, op).await?;
        }
        self.view(space_id, asset_id).await
    }

    pub async fn add_comment(&self, space_id: &str, asset_id: &str, text: &str) -> Result<SocialView, DomainError> {
        let signer = self.signer(space_id).await?;
        self.require_item(space_id, asset_id).await?;
        let text = comment_text(text).ok_or_else(text_error)?;
        let op = SocialOp::Comment {
            comment_id: comment_id(&rand::random::<[u8; 16]>()),
            asset_id: asset_id.to_string(),
            text,
            hlc: self.deps.hlc.next().await?,
        };
        self.record(space_id, signer, op).await?;
        self.view(space_id, asset_id).await
    }

    pub async fn edit_comment(&self, space_id: &str, id: &str, text: &str) -> Result<SocialView, DomainError> {
        let signer = self.signer(space_id).await?;
        let comment = self.require_comment(space_id, id).await?;
        let text = comment_text(text).ok_or_else(text_error)?;
        if comment.text.as_deref() != Some(text.as_str()) {
            let op = SocialOp::CommentEdit {
                comment_id: id.to_string(),
                text,
                hlc: self.deps.hlc.next().await?,
            };
            self.record(space_id, signer, op).await?;
        }
        self.view(space_id, &comment.asset_id).await
    }

    pub async fn delete_comment(&self, space_id: &str, id: &str) -> Result<SocialView, DomainError> {
        let signer = self.signer(space_id).await?;
        let comment = self.require_comment(space_id, id).await?;
        let op = SocialOp::CommentDelete {
            comment_id: id.to_string(),
            hlc: self.deps.hlc.next().await?,
        };
        self.record(space_id, signer, op).await?;
        self.view(space_id, &comment.asset_id).await
    }
}
