use std::collections::BTreeSet;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::DomainError;
use crate::spaces::{PERSONAL_SPACE_ID, SpaceScope};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub asset_ids: BTreeSet<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub deleted_at: Option<DateTime<Utc>>,
    /// Chosen on this device (not synced); always a member, `None` lets clients pick one.
    #[serde(default)]
    pub cover_asset_id: Option<String>,
    /// Library space of the item (`crate::spaces`); local, never synced.
    #[serde(default = "personal_space")]
    pub space_id: String,
}

fn personal_space() -> String {
    PERSONAL_SPACE_ID.to_string()
}

impl Album {
    /// A validated album with the optional fields at their defaults.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        asset_ids: BTreeSet<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        Self {
            id: id.into(),
            title: title.into(),
            asset_ids,
            created_at,
            updated_at,
            deleted_at: None,
            cover_asset_id: None,
            space_id: personal_space(),
        }
        .checked()
    }

    /// Construction-time invariant checks.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.id.trim().is_empty() {
            return Err(DomainError::invalid("Album id is required"));
        }
        if self.title.trim().is_empty() {
            return Err(DomainError::invalid("Album title is required"));
        }
        Ok(())
    }

    /// `self` after [`Album::validate`].
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    pub fn rename(&self, title: &str, at: DateTime<Utc>) -> Result<Album, DomainError> {
        if title.trim().is_empty() {
            return Err(DomainError::invalid("Album title is required"));
        }
        Ok(Album {
            title: title.to_string(),
            updated_at: at,
            ..self.clone()
        })
    }

    pub fn add_asset(&self, asset_id: &str, at: DateTime<Utc>) -> Result<Album, DomainError> {
        if asset_id.trim().is_empty() {
            return Err(DomainError::invalid("Asset id is required"));
        }
        let mut asset_ids = self.asset_ids.clone();
        asset_ids.insert(asset_id.to_string());
        Ok(Album {
            asset_ids,
            updated_at: at,
            ..self.clone()
        })
    }

    pub fn remove_asset(&self, asset_id: &str, at: DateTime<Utc>) -> Album {
        let mut asset_ids = self.asset_ids.clone();
        asset_ids.remove(asset_id);
        let cover = if self.cover_asset_id.as_deref() == Some(asset_id) {
            None
        } else {
            self.cover_asset_id.clone()
        };
        Album {
            asset_ids,
            cover_asset_id: cover,
            updated_at: at,
            ..self.clone()
        }
    }

    pub fn with_cover(&self, asset_id: Option<&str>, at: DateTime<Utc>) -> Result<Album, DomainError> {
        if let Some(asset_id) = asset_id {
            if !self.asset_ids.contains(asset_id) {
                return Err(DomainError::validation_failed(
                    "The cover must be a photo of the album",
                    crate::details! {"asset_id" => asset_id},
                ));
            }
        }
        Ok(Album {
            cover_asset_id: asset_id.map(str::to_string),
            updated_at: at,
            ..self.clone()
        })
    }

    pub fn mark_deleted(&self, at: DateTime<Utc>) -> Album {
        Album {
            deleted_at: Some(at),
            updated_at: at,
            ..self.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineGroup {
    pub day: NaiveDate,
    pub asset_ids: Vec<String>,
}

crate::str_enum! {
    pub enum TimelineFilter {
        All = "all",
        Favorites = "favorites",
        Videos = "videos",
        Screenshots = "screenshots",
        Motion = "motion",
        Album = "album",
        Device = "device",
        Person = "person",
    }
}

impl Default for TimelineFilter {
    fn default() -> Self {
        TimelineFilter::All
    }
}

impl TimelineFilter {
    /// Kinds that carry an id (`album:<id>`, `device:<id>`, `person:<id>`).
    pub fn valued(self) -> bool {
        matches!(
            self,
            TimelineFilter::Album | TimelineFilter::Device | TimelineFilter::Person
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimelineFilterSpec {
    pub kind: TimelineFilter,
    /// Album id (`album`), device id (`device`) or person or group id (`person`); None for the other kinds.
    pub value: Option<String>,
    /// The space whose photos the filter reads; the personal one unless [`TimelineFilterSpec::in_scope`] says so.
    #[serde(default)]
    pub scope: SpaceScope,
}

impl TimelineFilterSpec {
    /// A validated spec.
    pub fn new(kind: TimelineFilter, value: Option<String>) -> Result<Self, DomainError> {
        let spec = Self {
            kind,
            value,
            scope: SpaceScope::default(),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn in_scope(mut self, scope: SpaceScope) -> Self {
        self.scope = scope;
        self
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.kind.valued() {
            let missing = self.value.as_deref().is_none_or(|value| value.trim().is_empty());
            if missing {
                return Err(DomainError::validation_failed(
                    "Timeline filter needs an id",
                    crate::details! {"filter" => self.kind.as_str()},
                ));
            }
        } else if self.value.is_some() {
            return Err(DomainError::validation_failed(
                "Timeline filter takes no id",
                crate::details! {"filter" => self.kind.as_str()},
            ));
        }
        Ok(())
    }

    /// `all` | `favorites` | `videos` | `screenshots` | `motion` | `album:<id>` | `device:<id>` | `person:<id>`;
    /// empty = all.
    pub fn parse(raw: Option<&str>) -> Result<TimelineFilterSpec, DomainError> {
        let Some(raw) = raw else {
            return Ok(TimelineFilterSpec::default());
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(TimelineFilterSpec::default());
        }
        let (name, separator, value) = match trimmed.split_once(':') {
            Some((name, value)) => (name, true, value),
            None => (trimmed, false, ""),
        };
        let kind: TimelineFilter = name.parse().map_err(|_| {
            DomainError::validation_failed("Unknown timeline filter", crate::details! {"filter" => raw})
        })?;
        if kind.valued() != separator {
            return Err(DomainError::validation_failed(
                "Invalid timeline filter",
                crate::details! {"filter" => raw},
            ));
        }
        TimelineFilterSpec::new(kind, if separator { Some(value.to_string()) } else { None })
    }

    pub fn wire(&self) -> String {
        match &self.value {
            Some(value) => format!("{}:{value}", self.kind.as_str()),
            None => self.kind.as_str().to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineMonth {
    /// Local month `YYYY-MM`.
    pub month: String,
    pub count: i64,
    pub first_cursor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDay {
    pub years_ago: i64,
    /// Local day `YYYY-MM-DD`.
    pub day: String,
    pub count: i64,
    pub cover_asset_id: String,
    pub cursor: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: TimelineFilter, value: Option<&str>) -> TimelineFilterSpec {
        TimelineFilterSpec::new(kind, value.map(str::to_string)).unwrap()
    }

    #[test]
    fn timeline_filter_parse() {
        let cases: Vec<(Option<&str>, TimelineFilterSpec)> = vec![
            (None, TimelineFilterSpec::default()),
            (Some(""), TimelineFilterSpec::default()),
            (Some("all"), spec(TimelineFilter::All, None)),
            (Some("favorites"), spec(TimelineFilter::Favorites, None)),
            (Some("motion"), spec(TimelineFilter::Motion, None)),
            (Some("album:album_1"), spec(TimelineFilter::Album, Some("album_1"))),
            (Some("person:grp_1"), spec(TimelineFilter::Person, Some("grp_1"))),
            (Some("device:dev:1"), spec(TimelineFilter::Device, Some("dev:1"))),
        ];
        for (raw, expected) in cases {
            let parsed = TimelineFilterSpec::parse(raw).unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(TimelineFilterSpec::parse(Some(&parsed.wire())).unwrap(), parsed);
        }
    }

    #[test]
    fn timeline_filter_parse_rejects_invalid() {
        for raw in ["nope", "album", "album:", "favorites:x", "device"] {
            let error = TimelineFilterSpec::parse(Some(raw)).unwrap_err();
            assert_eq!(error.code, "validation_failed", "{raw}");
        }
    }

    #[test]
    fn album_cover_and_membership() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).unwrap();
        let album = Album::new("al", "Trip", BTreeSet::new(), at, at).unwrap();
        assert!(Album::new("al", " ", BTreeSet::new(), at, at).is_err());
        let album = album.add_asset("a1", at).unwrap();
        assert!(album.with_cover(Some("zz"), at).is_err());
        let album = album.with_cover(Some("a1"), at).unwrap();
        assert_eq!(album.cover_asset_id.as_deref(), Some("a1"));
        let album = album.remove_asset("a1", at);
        assert_eq!(album.cover_asset_id, None);
        assert!(album.asset_ids.is_empty());
        assert!(album.rename("", at).is_err());
    }
}
