//! What the other members did in a shared space ("Novedades"), derived from the items this device has, and how far
//! this person got with it on this device.
//!
//! The news of a space start when this device first caught up with it (`SpaceNote::news_since`): what was there
//! before is not news. What an item says is when it was added, so what somebody added while they were offline before
//! that moment is not either.

use chrono::{DateTime, Duration, Utc};

use bento_domain::errors::DomainError;
use bento_domain::space_news::{
    NewsMarks, SPACE_NEWS_DAYS, SeenNews, SpaceEventKind, SpaceNews, SpaceNewsMark, group_news,
};
use bento_domain::sync_state::SPACE_NEWS;
use bento_ports::sync::SyncStateStorePort;

use super::SharedSpaces;

/// Nothing older than this is news.
pub(super) fn news_from(since: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    since.max(now - Duration::days(SPACE_NEWS_DAYS))
}

async fn marks(state: &dyn SyncStateStorePort) -> Result<NewsMarks, DomainError> {
    let text = state.get_value(SPACE_NEWS).await?;
    // Marks that do not parse start again: at worst something is told twice.
    Ok(text
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default())
}

impl SharedSpaces {
    /// What others did in a mounted space, newest first, at most `limit` entries.
    pub async fn events(&self, space_id: &str, limit: usize) -> Result<Vec<SpaceNews>, DomainError> {
        self.deps.sessions.require(space_id).await?;
        let row = self.row(space_id).await?;
        let me = self.personal().await?.account.user_id;
        let Some(since) = self.notes.all().await?.get(space_id).and_then(|note| note.news_since) else {
            return Ok(Vec::new());
        };
        let now = self.deps.clock.now();
        let from = news_from(since, now);
        let mut actions = Vec::new();
        for kind in [SpaceEventKind::Added, SpaceEventKind::Trashed] {
            actions.extend(self.deps.news.others_did(space_id, me, kind, from).await?);
        }
        let zone = self.deps.time_zone.current_zone();
        let mut news = group_news(actions, zone.as_deref());
        let marks = marks(self.parts(space_id)?.state.as_ref()).await?;
        marks.apply(&mut news, row.notify, now, zone.as_deref());
        news.truncate(limit);
        Ok(news)
    }

    /// Note on this device that `entries` were shown or announced, as the client had them.
    pub async fn mark_events(
        &self,
        space_id: &str,
        mark: SpaceNewsMark,
        entries: &[SeenNews],
    ) -> Result<(), DomainError> {
        self.deps.sessions.require(space_id).await?;
        let state = self.parts(space_id)?.state;
        let _guard = self.marking.lock().await;
        let before = marks(state.as_ref()).await?;
        let mut after = before.clone();
        let zone = self.deps.time_zone.current_zone();
        after.mark(mark, entries, self.deps.clock.now(), zone.as_deref());
        if after == before {
            return Ok(());
        }
        let text = serde_json::to_string(&after).map_err(|_| DomainError::integrity("space_news"))?;
        state.set_value(SPACE_NEWS, &text).await
    }
}
