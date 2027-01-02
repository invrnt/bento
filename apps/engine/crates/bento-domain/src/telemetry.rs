//! Usage statistics (telemetry): levels, the closed list of events and fields, buckets and the local state.
//!
//! What is sent, and what never is, is documented for users in `docs/user/{es,en}/` (telemetría / telemetry) and in the
//! privacy policy; the hosted side validates the same list (`apps/site/functions/api/telemetry/`). A new event or field
//! changes all of them in one change.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Days, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Version of the batch format; the server rejects other versions.
pub const SCHEMA_VERSION: u32 = 1;
/// A pseudonym lives at most this long (about 13 months), then a new one replaces it. Using the app never extends it.
pub const PSEUDONYM_LIFETIME_DAYS: u64 = 396;
/// Sent batches kept on the device so people can read exactly what left it.
pub const HISTORY_DAYS: u64 = 30;
/// A batch that cannot be delivered is dropped after this many attempts or this many days.
pub const MAX_ATTEMPTS: u32 = 3;
pub const PENDING_MAX_DAYS: u64 = 7;
/// Hours between delivery attempts of one batch.
pub const RETRY_HOURS: i64 = 8;
/// Daily counters stop here: the exact number of a heavy day says nothing more.
pub const MAX_DAILY_COUNT: u32 = 999;
/// Days between two snapshots of settings, library and spaces.
pub const SNAPSHOT_INTERVAL_DAYS: u64 = 7;
/// Most spaces listed in one `spaces.weekly` event.
pub const MAX_SPACES_LISTED: usize = 50;
/// Pseudonyms remembered so "delete my data" can still reach them after a reset or turning statistics off.
pub const MAX_REMEMBERED_INSTALLS: usize = 3;
const INSTALL_HASH_PREFIX: &str = "bento-telemetry-v1:";

/// How much is sent. `Full` (crash reports, timings) may come later and would never be on by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryLevel {
    Off,
    Minimal,
}

impl TelemetryLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "no" => Some(Self::Off),
            "minimal" | "on" | "1" | "true" | "yes" => Some(Self::Minimal),
            _ => None,
        }
    }
}

/// Why the level is what it is. Everything but `Saved` and `Default` locks the switch in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LevelSource {
    /// `DO_NOT_TRACK` is set.
    DoNotTrack,
    /// `BENTO_TELEMETRY` is set.
    Environment,
    /// A CI runner or a development build: statistics would only inflate the counts.
    Automation,
    /// The person chose it in Settings or with `bento telemetry`.
    Saved,
    /// Nobody chose: [`default_level`].
    Default,
}

impl LevelSource {
    pub fn locked(self) -> bool {
        !matches!(self, Self::Saved | Self::Default)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryStatus {
    pub level: TelemetryLevel,
    pub source: LevelSource,
}

/// Variables that end a CI run's statistics (as T3 Code and most CLIs do).
const AUTOMATION_VARIABLES: &[&str] = &[
    "CI",
    "GITHUB_ACTIONS",
    "GITLAB_CI",
    "BUILDKITE",
    "CIRCLECI",
    "JENKINS_URL",
    "TF_BUILD",
    "TRAVIS",
    "TEAMCITY_VERSION",
];

/// What the process environment says about statistics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryEnvironment {
    pub do_not_track: bool,
    /// `BENTO_TELEMETRY`; an unknown value means off.
    pub forced: Option<TelemetryLevel>,
    pub automation: bool,
}

impl TelemetryEnvironment {
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| lookup(name).is_some_and(|value| truthy(&value));
        Self {
            do_not_track: set("DO_NOT_TRACK"),
            forced: lookup("BENTO_TELEMETRY")
                .filter(|value| !value.trim().is_empty())
                .map(|value| TelemetryLevel::parse(&value).unwrap_or(TelemetryLevel::Off)),
            automation: AUTOMATION_VARIABLES.iter().any(|name| set(name)),
        }
    }
}

fn truthy(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    !value.is_empty() && !matches!(value.as_str(), "0" | "false" | "no" | "off")
}

/// The level when nobody chose one. Takes the device's region so a region-specific default (for example off in the
/// European Union) can be added here without touching anything else; today every region gets `Minimal`.
pub fn default_level(_region: Option<&str>) -> TelemetryLevel {
    TelemetryLevel::Minimal
}

/// First match wins: `DO_NOT_TRACK`, `BENTO_TELEMETRY`, CI or a development build, the saved choice, the default.
pub fn resolve_status(
    environment: &TelemetryEnvironment,
    saved: Option<TelemetryLevel>,
    release_build: bool,
    region: Option<&str>,
) -> TelemetryStatus {
    let status = |level, source| TelemetryStatus { level, source };
    if environment.do_not_track {
        return status(TelemetryLevel::Off, LevelSource::DoNotTrack);
    }
    if let Some(level) = environment.forced {
        return status(level, LevelSource::Environment);
    }
    if environment.automation || !release_build {
        return status(TelemetryLevel::Off, LevelSource::Automation);
    }
    match saved {
        Some(level) => status(level, LevelSource::Saved),
        None => status(default_level(region), LevelSource::Default),
    }
}

/// What the server stores (after keying it again): never the random id itself.
pub fn install_hash(install_id: &str) -> String {
    hex::encode(Sha256::digest(format!("{INSTALL_HASH_PREFIX}{install_id}").as_bytes()))
}

/// The closed list of counted actions (`usage.daily`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Feature {
    FilesUploaded,
    FilesDownloaded,
    FilesOpened,
    FoldersCreated,
    SearchQueries,
    AlbumsCreated,
    FavoritesChanged,
    PhotoEdits,
    ItemsTrashed,
    ItemsRestored,
    TelegramShares,
    InboxImports,
    TakeoutImports,
    FolderImports,
    BackupSourcesAdded,
    DevicePairings,
    SpacesCreated,
    SpaceInvitesCreated,
    SpaceJoins,
    SpaceItemsMoved,
}

impl Feature {
    pub const ALL: &'static [Feature] = &[
        Self::FilesUploaded,
        Self::FilesDownloaded,
        Self::FilesOpened,
        Self::FoldersCreated,
        Self::SearchQueries,
        Self::AlbumsCreated,
        Self::FavoritesChanged,
        Self::PhotoEdits,
        Self::ItemsTrashed,
        Self::ItemsRestored,
        Self::TelegramShares,
        Self::InboxImports,
        Self::TakeoutImports,
        Self::FolderImports,
        Self::BackupSourcesAdded,
        Self::DevicePairings,
        Self::SpacesCreated,
        Self::SpaceInvitesCreated,
        Self::SpaceJoins,
        Self::SpaceItemsMoved,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FilesUploaded => "files_uploaded",
            Self::FilesDownloaded => "files_downloaded",
            Self::FilesOpened => "files_opened",
            Self::FoldersCreated => "folders_created",
            Self::SearchQueries => "search_queries",
            Self::AlbumsCreated => "albums_created",
            Self::FavoritesChanged => "favorites_changed",
            Self::PhotoEdits => "photo_edits",
            Self::ItemsTrashed => "items_trashed",
            Self::ItemsRestored => "items_restored",
            Self::TelegramShares => "telegram_shares",
            Self::InboxImports => "inbox_imports",
            Self::TakeoutImports => "takeout_imports",
            Self::FolderImports => "folder_imports",
            Self::BackupSourcesAdded => "backup_sources_added",
            Self::DevicePairings => "device_pairings",
            Self::SpacesCreated => "spaces_created",
            Self::SpaceInvitesCreated => "space_invites_created",
            Self::SpaceJoins => "space_joins",
            Self::SpaceItemsMoved => "space_items_moved",
        }
    }
}

/// Which limit of a shared space stopped an action (`space.limit_reached`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceLimit {
    /// `MAX_SPACE_MEMBERS` (10 people).
    Members,
    /// `MAX_OPEN_INVITES` (20 open invitations).
    OpenInvites,
}

impl SpaceLimit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Members => "members",
            Self::OpenInvites => "open_invites",
        }
    }

    pub fn from_error_code(code: &str) -> Option<Self> {
        match code {
            crate::space_invites::SPACE_MEMBERS_LIMIT => Some(Self::Members),
            crate::space_invites::SPACE_INVITES_LIMIT => Some(Self::OpenInvites),
            _ => None,
        }
    }
}

/// First-use milestones (`onboarding.step`), each sent once per pseudonym.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingStep {
    LibraryConnected,
    FirstUpload,
    SecondDevice,
    FirstSpaceCreated,
    FirstSpaceJoined,
}

/// Rough number of items: `0`, `1-99`, `100-999`, `1k-10k`, `10k-100k`, `100k+`.
pub fn items_bucket(count: u64) -> &'static str {
    match count {
        0 => "0",
        1..=99 => "1-99",
        100..=999 => "100-999",
        1_000..=9_999 => "1k-10k",
        10_000..=99_999 => "10k-100k",
        _ => "100k+",
    }
}

/// Rough size: `<1GB`, `1-10GB`, `10-100GB`, `100GB-1TB`, `1TB+`.
pub fn size_bucket(bytes: u64) -> &'static str {
    const GB: u64 = 1_000_000_000;
    match bytes {
        b if b < GB => "<1GB",
        b if b < 10 * GB => "1-10GB",
        b if b < 100 * GB => "10-100GB",
        b if b < 1_000 * GB => "100GB-1TB",
        _ => "1TB+",
    }
}

/// Linked devices: the exact number up to 9, then `10+`.
pub fn devices_bucket(count: u64) -> String {
    if count >= 10 {
        "10+".to_string()
    } else {
        count.to_string()
    }
}

/// Days since the pseudonym was created: `0d`, `1-6d`, `7-29d`, `30-89d`, `90d+`.
pub fn age_bucket(days: i64) -> &'static str {
    match days {
        i64::MIN..=0 => "0d",
        1..=6 => "1-6d",
        7..=29 => "7-29d",
        30..=89 => "30-89d",
        _ => "90d+",
    }
}

/// One event. The JSON shape (`name` plus fields) is the wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name")]
pub enum TelemetryEvent {
    /// Bento ran that day; `background_only` when no screen or command used it.
    #[serde(rename = "app.active")]
    AppActive { background_only: bool },
    /// How many times each feature was used that day (only the ones above zero).
    #[serde(rename = "usage.daily")]
    UsageDaily { counts: BTreeMap<String, u32> },
    #[serde(rename = "space.limit_reached")]
    SpaceLimitReached { limit: SpaceLimit, count: u32 },
    #[serde(rename = "settings.weekly")]
    SettingsWeekly {
        auto_backup: bool,
        ocr: bool,
        smart_search: bool,
        devices: String,
    },
    #[serde(rename = "library.weekly")]
    LibraryWeekly {
        items: String,
        size: String,
        media_items: String,
        media_size: String,
    },
    /// `member_counts`: people in each shared space this device belongs to, sorted.
    #[serde(rename = "spaces.weekly")]
    SpacesWeekly {
        owned: u32,
        joined: u32,
        member_counts: Vec<u32>,
        open_invites_max: u32,
    },
    #[serde(rename = "onboarding.step")]
    OnboardingStep { step: OnboardingStep, install_age: String },
    /// The engine started on a new version.
    #[serde(rename = "update.result")]
    UpdateResult {
        from_version: String,
        to_version: String,
        result: String,
    },
}

/// One delivery: the shared fields once, then the events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryBatch {
    pub schema: u32,
    pub install: String,
    pub day: NaiveDate,
    pub app_version: String,
    pub channel: String,
    pub platform: String,
    pub runtime: String,
    pub os_major: String,
    pub arch: String,
    pub events: Vec<TelemetryEvent>,
}

/// The device facts every batch carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryContext {
    pub app_version: String,
    pub platform: String,
    pub runtime: String,
    pub os_major: String,
    pub arch: String,
}

impl TelemetryContext {
    /// `beta` for pre-release versions (`0.7.0-beta.1`), `stable` otherwise.
    pub fn channel(&self) -> &'static str {
        if self.app_version.contains('-') {
            "beta"
        } else {
            "stable"
        }
    }

    pub fn batch(&self, install: &str, day: NaiveDate, events: Vec<TelemetryEvent>) -> TelemetryBatch {
        TelemetryBatch {
            schema: SCHEMA_VERSION,
            install: install.to_string(),
            day,
            app_version: self.app_version.clone(),
            channel: self.channel().to_string(),
            platform: self.platform.clone(),
            runtime: self.runtime.clone(),
            os_major: self.os_major.clone(),
            arch: self.arch.clone(),
            events,
        }
    }
}

/// `windows`, `macos`, `linux`, `android`, `ios` or `other`. `phone` is the embedded phone platform, if any.
pub fn platform_name(os: &str, phone: Option<&str>) -> &'static str {
    match phone {
        Some("android") => return "android",
        Some("ios") => return "ios",
        _ => {}
    }
    match os {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        _ => "other",
    }
}

/// `x64`, `arm64` or `other`.
pub fn arch_name(arch: &str) -> &'static str {
    match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => "other",
    }
}

/// The major part of an OS version (`14.6.1` -> `14`, `10.0.22631` -> `10`); `unknown` when there is none.
pub fn os_major(version: &str) -> String {
    let major: String = version.trim().chars().take_while(char::is_ascii_digit).collect();
    if major.is_empty() { "unknown".to_string() } else { major }
}

/// What the device holds right now; turned into the weekly events and the onboarding steps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetrySnapshot {
    pub items: u64,
    pub bytes: u64,
    pub media_items: u64,
    pub media_bytes: u64,
    pub devices: u64,
    pub backup_sources: u64,
    pub ocr: bool,
    pub smart_search: bool,
    /// Shared spaces: (owned by this person, active members).
    pub spaces: Vec<(bool, u32)>,
    pub open_invites_max: u32,
}

impl TelemetrySnapshot {
    pub fn weekly_events(&self) -> Vec<TelemetryEvent> {
        let mut member_counts: Vec<u32> = self.spaces.iter().map(|(_, members)| *members).collect();
        member_counts.sort_unstable();
        member_counts.truncate(MAX_SPACES_LISTED);
        let owned = self.spaces.iter().filter(|(owned, _)| *owned).count() as u32;
        vec![
            TelemetryEvent::SettingsWeekly {
                auto_backup: self.backup_sources > 0,
                ocr: self.ocr,
                smart_search: self.smart_search,
                devices: devices_bucket(self.devices),
            },
            TelemetryEvent::LibraryWeekly {
                items: items_bucket(self.items).to_string(),
                size: size_bucket(self.bytes).to_string(),
                media_items: items_bucket(self.media_items).to_string(),
                media_size: size_bucket(self.media_bytes).to_string(),
            },
            TelemetryEvent::SpacesWeekly {
                owned,
                joined: self.spaces.len() as u32 - owned,
                member_counts,
                open_invites_max: self.open_invites_max,
            },
        ]
    }

    pub fn reached_steps(&self) -> Vec<OnboardingStep> {
        let mut steps = Vec::new();
        if self.devices > 0 {
            steps.push(OnboardingStep::LibraryConnected);
        }
        if self.items > 0 {
            steps.push(OnboardingStep::FirstUpload);
        }
        if self.devices > 1 {
            steps.push(OnboardingStep::SecondDevice);
        }
        if self.spaces.iter().any(|(owned, _)| *owned) {
            steps.push(OnboardingStep::FirstSpaceCreated);
        }
        if self.spaces.iter().any(|(owned, _)| !*owned) {
            steps.push(OnboardingStep::FirstSpaceJoined);
        }
        steps
    }
}

/// A batch waiting for delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingBatch {
    pub batch: TelemetryBatch,
    pub attempts: u32,
    pub next_attempt_at: DateTime<Utc>,
}

/// A delivered batch, kept for [`HISTORY_DAYS`] so people can see what was sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentBatch {
    pub sent_at: DateTime<Utc>,
    pub batch: TelemetryBatch,
}

/// Everything statistics keep on the device (`<data_dir>/telemetry.json`). Never synced through Telegram.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryState {
    /// The person's own choice; `None` until they make one.
    #[serde(default)]
    pub saved_level: Option<TelemetryLevel>,
    #[serde(default)]
    pub saved_at: Option<DateTime<Utc>>,
    /// The random pseudonym (UUID v4); only its [`install_hash`] leaves the device.
    #[serde(default)]
    pub install_id: Option<String>,
    #[serde(default)]
    pub install_created: Option<NaiveDate>,
    /// Hashes of this and recent pseudonyms, for "delete my data".
    #[serde(default)]
    pub known_installs: Vec<String>,
    /// The day the counters below belong to.
    #[serde(default)]
    pub day: Option<NaiveDate>,
    #[serde(default)]
    pub counts: BTreeMap<String, u32>,
    #[serde(default)]
    pub limits: BTreeMap<SpaceLimit, u32>,
    #[serde(default)]
    pub foreground: bool,
    /// The last day an `app.active` was queued.
    #[serde(default)]
    pub active_day: Option<NaiveDate>,
    #[serde(default)]
    pub last_snapshot: Option<NaiveDate>,
    #[serde(default)]
    pub steps_sent: BTreeSet<OnboardingStep>,
    #[serde(default)]
    pub last_version: Option<String>,
    #[serde(default)]
    pub pending: Vec<PendingBatch>,
    #[serde(default)]
    pub history: Vec<SentBatch>,
}

impl TelemetryState {
    /// Forget the pseudonym and everything not yet sent (statistics turned off, or a new pseudonym).
    pub fn drop_collection(&mut self) {
        self.install_id = None;
        self.install_created = None;
        self.day = None;
        self.counts.clear();
        self.limits.clear();
        self.foreground = false;
        self.active_day = None;
        self.last_snapshot = None;
        self.steps_sent.clear();
        self.pending.clear();
    }

    /// The current pseudonym's hash, creating a new pseudonym when there is none or the old one is
    /// [`PSEUDONYM_LIFETIME_DAYS`] old. `new_id` supplies the random UUID.
    pub fn ensure_install(&mut self, today: NaiveDate, new_id: impl FnOnce() -> String) -> String {
        let expired = self
            .install_created
            .and_then(|created| created.checked_add_days(Days::new(PSEUDONYM_LIFETIME_DAYS)))
            .is_none_or(|expires| today >= expires);
        if self.install_id.is_none() || expired {
            if self.install_id.is_some() {
                // A pseudonym's history ends with it: nothing counted under the old one carries over.
                self.drop_collection();
            }
            let id = new_id();
            let hash = install_hash(&id);
            self.install_id = Some(id);
            self.install_created = Some(today);
            self.known_installs.retain(|known| known != &hash);
            self.known_installs.insert(0, hash);
            self.known_installs.truncate(MAX_REMEMBERED_INSTALLS);
        }
        install_hash(self.install_id.as_deref().unwrap_or_default())
    }

    pub fn count(&mut self, feature: Feature) {
        let count = self.counts.entry(feature.as_str().to_string()).or_default();
        *count = (*count + 1).min(MAX_DAILY_COUNT);
    }

    pub fn count_limit(&mut self, limit: SpaceLimit) {
        let count = self.limits.entry(limit).or_default();
        *count = (*count + 1).min(MAX_DAILY_COUNT);
    }

    /// The events of `self.day` so far, emptying the counters.
    pub fn take_day_events(&mut self) -> Vec<TelemetryEvent> {
        let mut events = Vec::new();
        if self.active_day != self.day {
            events.push(TelemetryEvent::AppActive {
                background_only: !self.foreground,
            });
            self.active_day = self.day;
        }
        let counts: BTreeMap<String, u32> = std::mem::take(&mut self.counts)
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .collect();
        if !counts.is_empty() {
            events.push(TelemetryEvent::UsageDaily { counts });
        }
        for (limit, count) in std::mem::take(&mut self.limits) {
            events.push(TelemetryEvent::SpaceLimitReached { limit, count });
        }
        self.foreground = false;
        events
    }

    /// Keeps the last [`HISTORY_DAYS`] of sent batches and drops batches nobody could deliver.
    pub fn prune(&mut self, now: DateTime<Utc>) {
        let history_from = now - chrono::Duration::days(HISTORY_DAYS as i64);
        self.history.retain(|sent| sent.sent_at >= history_from);
        let pending_from = now.date_naive() - chrono::Duration::days(PENDING_MAX_DAYS as i64);
        self.pending
            .retain(|pending| pending.attempts < MAX_ATTEMPTS && pending.batch.day >= pending_from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn env(pairs: &[(&str, &str)]) -> TelemetryEnvironment {
        let map: BTreeMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        TelemetryEnvironment::from_lookup(|name| map.get(name).cloned())
    }

    #[test]
    fn statistics_are_on_by_default_in_release_builds() {
        let status = resolve_status(&env(&[]), None, true, None);
        assert_eq!(status.level, TelemetryLevel::Minimal);
        assert_eq!(status.source, LevelSource::Default);
        assert_eq!(default_level(Some("DE")), TelemetryLevel::Minimal);
    }

    #[test]
    fn do_not_track_and_bento_telemetry_win_over_the_saved_choice() {
        let saved = Some(TelemetryLevel::Minimal);
        let status = resolve_status(&env(&[("DO_NOT_TRACK", "1")]), saved, true, None);
        assert_eq!(
            (status.level, status.source),
            (TelemetryLevel::Off, LevelSource::DoNotTrack)
        );
        assert!(status.source.locked());
        let status = resolve_status(&env(&[("DO_NOT_TRACK", "0")]), saved, true, None);
        assert_eq!(status.source, LevelSource::Saved);
        let status = resolve_status(&env(&[("BENTO_TELEMETRY", "off")]), saved, true, None);
        assert_eq!(
            (status.level, status.source),
            (TelemetryLevel::Off, LevelSource::Environment)
        );
        let status = resolve_status(&env(&[("BENTO_TELEMETRY", "bogus")]), saved, true, None);
        assert_eq!(status.level, TelemetryLevel::Off);
        let forced = resolve_status(
            &env(&[("BENTO_TELEMETRY", "minimal"), ("CI", "true")]),
            None,
            true,
            None,
        );
        assert_eq!(forced.level, TelemetryLevel::Minimal);
    }

    #[test]
    fn ci_and_development_builds_send_nothing() {
        let status = resolve_status(&env(&[("GITHUB_ACTIONS", "true")]), None, true, None);
        assert_eq!(
            (status.level, status.source),
            (TelemetryLevel::Off, LevelSource::Automation)
        );
        let status = resolve_status(&env(&[]), Some(TelemetryLevel::Minimal), false, None);
        assert_eq!(status.level, TelemetryLevel::Off);
    }

    #[test]
    fn a_saved_choice_is_kept() {
        let status = resolve_status(&env(&[]), Some(TelemetryLevel::Off), true, None);
        assert_eq!((status.level, status.source), (TelemetryLevel::Off, LevelSource::Saved));
        assert!(!status.source.locked());
    }

    #[test]
    fn the_pseudonym_is_hashed_and_renewed_after_thirteen_months() {
        let mut state = TelemetryState::default();
        let first = state.ensure_install(day("2026-01-01"), || "a".into());
        assert_eq!(first, install_hash("a"));
        assert_eq!(first.len(), 64);
        assert_ne!(first, "a");
        assert_eq!(state.ensure_install(day("2027-01-31"), || "b".into()), first);
        let renewed = state.ensure_install(day("2027-02-01"), || "b".into());
        assert_eq!(renewed, install_hash("b"));
        assert_eq!(state.known_installs, vec![install_hash("b"), install_hash("a")]);
    }

    #[test]
    fn counters_are_capped_and_emptied_with_the_day() {
        let mut state = TelemetryState {
            day: Some(day("2026-12-27")),
            foreground: true,
            ..TelemetryState::default()
        };
        for _ in 0..1200 {
            state.count(Feature::SearchQueries);
        }
        state.count_limit(SpaceLimit::Members);
        let events = state.take_day_events();
        assert_eq!(
            events,
            vec![
                TelemetryEvent::AppActive { background_only: false },
                TelemetryEvent::UsageDaily {
                    counts: BTreeMap::from([("search_queries".to_string(), MAX_DAILY_COUNT)])
                },
                TelemetryEvent::SpaceLimitReached {
                    limit: SpaceLimit::Members,
                    count: 1
                },
            ]
        );
        assert!(state.take_day_events().is_empty());
    }

    #[test]
    fn the_wire_format_names_each_event() {
        let event = TelemetryEvent::SpacesWeekly {
            owned: 1,
            joined: 0,
            member_counts: vec![9],
            open_invites_max: 1,
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"name": "spaces.weekly", "owned": 1, "joined": 0, "member_counts": [9], "open_invites_max": 1})
        );
    }

    #[test]
    fn snapshots_become_buckets_never_exact_sizes() {
        let snapshot = TelemetrySnapshot {
            items: 1234,
            bytes: 42_000_000_000,
            media_items: 1000,
            media_bytes: 41_000_000_000,
            devices: 2,
            backup_sources: 1,
            ocr: true,
            smart_search: false,
            spaces: vec![(true, 9), (false, 4)],
            open_invites_max: 2,
        };
        let events = snapshot.weekly_events();
        assert!(events.contains(&TelemetryEvent::LibraryWeekly {
            items: "1k-10k".into(),
            size: "10-100GB".into(),
            media_items: "1k-10k".into(),
            media_size: "10-100GB".into(),
        }));
        assert!(events.contains(&TelemetryEvent::SpacesWeekly {
            owned: 1,
            joined: 1,
            member_counts: vec![4, 9],
            open_invites_max: 2,
        }));
        assert_eq!(snapshot.reached_steps().len(), 5);
    }

    #[test]
    fn buckets_and_names() {
        assert_eq!(items_bucket(0), "0");
        assert_eq!(items_bucket(100_000), "100k+");
        assert_eq!(size_bucket(999_999_999), "<1GB");
        assert_eq!(size_bucket(2_000_000_000_000), "1TB+");
        assert_eq!(devices_bucket(12), "10+");
        assert_eq!(age_bucket(45), "30-89d");
        assert_eq!(os_major("10.0.22631"), "10");
        assert_eq!(os_major(""), "unknown");
        assert_eq!(arch_name("aarch64"), "arm64");
        assert_eq!(platform_name("linux", Some("android")), "android");
        assert_eq!(platform_name("macos", Some("ios")), "ios");
        assert_eq!(platform_name("macos", None), "macos");
    }

    #[test]
    fn prune_drops_old_history_and_undeliverable_batches() {
        let now: DateTime<Utc> = "2026-12-27T00:00:00Z".parse().unwrap();
        let context = TelemetryContext {
            app_version: "0.6.0".into(),
            platform: "linux".into(),
            runtime: "desktop".into(),
            os_major: "6".into(),
            arch: "x64".into(),
        };
        let batch = |d: &str| context.batch("h", day(d), vec![]);
        let mut state = TelemetryState {
            history: vec![
                SentBatch {
                    sent_at: now - chrono::Duration::days(31),
                    batch: batch("2026-11-26"),
                },
                SentBatch {
                    sent_at: now,
                    batch: batch("2026-12-26"),
                },
            ],
            pending: vec![
                PendingBatch {
                    batch: batch("2026-12-10"),
                    attempts: 0,
                    next_attempt_at: now,
                },
                PendingBatch {
                    batch: batch("2026-12-26"),
                    attempts: 3,
                    next_attempt_at: now,
                },
                PendingBatch {
                    batch: batch("2026-12-26"),
                    attempts: 1,
                    next_attempt_at: now,
                },
            ],
            ..TelemetryState::default()
        };
        state.prune(now);
        assert_eq!(state.history.len(), 1);
        assert_eq!(state.pending.len(), 1);
        assert_eq!(context.channel(), "stable");
    }
}
