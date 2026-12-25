//! What the other members of a shared space did with its content ("Novedades"): grouping by person, kind and day, what
//! this device already told, and a member who sends many items to the trash at once.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::assets::AssetKind;
use crate::photo_time::local_date;
use crate::spaces::SpacePerson;

/// How far back the news of a space go.
pub const SPACE_NEWS_DAYS: i64 = 30;
pub const DEFAULT_SPACE_NEWS: usize = 50;
pub const MAX_SPACE_NEWS: usize = 200;
/// Items named by each entry, newest first.
pub const MAX_NEWS_SAMPLES: usize = 50;

/// A member who sends more items than this to the trash within [`BULK_TRASH_HOURS`] is told to everyone else.
pub const BULK_TRASH_ITEMS: usize = 200;
pub const BULK_TRASH_HOURS: i64 = 24;

crate::str_enum! {
    pub enum SpaceEventKind {
        Added = "added",
        Trashed = "trashed",
    }
}

crate::str_enum! {
    /// How far a person got with an entry on this device.
    pub enum SpaceNewsMark {
        /// It was shown, or the strip was dismissed.
        Seen = "seen",
        /// The system notification was posted.
        Notified = "notified",
    }
}

/// One item another member added or sent to the trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceAction {
    pub user: SpacePerson,
    pub kind: SpaceEventKind,
    pub at: DateTime<Utc>,
    pub item: NewsItem,
}

/// What a client needs to show and open an item of the news.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsItem {
    pub asset_id: String,
    pub kind: AssetKind,
    pub name: String,
    /// `None` at the root and for photos that are in no folder.
    pub folder_id: Option<String>,
}

impl NewsItem {
    fn is_media(&self) -> bool {
        matches!(self.kind, AssetKind::Image | AssetKind::Video)
    }
}

/// What one member did on one day of this device's calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceNews {
    pub id: String,
    pub user: SpacePerson,
    pub kind: SpaceEventKind,
    pub count: i64,
    /// Of `count`, the photos and videos.
    pub media_count: i64,
    pub day: NaiveDate,
    pub last_at: DateTime<Utc>,
    /// The newest [`MAX_NEWS_SAMPLES`].
    pub samples: Vec<NewsItem>,
    pub seen: bool,
    /// Post a system notification for it now.
    pub notify: bool,
}

/// An entry as the client showed it: what came in since is still news.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenNews {
    pub id: String,
    pub count: i64,
    pub last_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SeenMark {
    count: i64,
    last_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NotifiedMark {
    /// The latest day this person was told about; earlier ones went with it.
    day: NaiveDate,
    at: DateTime<Utc>,
    /// Days told that had not come: the clock of whoever added those items was ahead. They say nothing about the days
    /// before them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    ahead: BTreeSet<NaiveDate>,
}

impl NotifiedMark {
    fn covers(&self, day: NaiveDate) -> bool {
        day <= self.day || self.ahead.contains(&day)
    }
}

/// What this device told about one space.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewsMarks {
    seen: BTreeMap<String, SeenMark>,
    notified: BTreeMap<i64, NotifiedMark>,
}

fn news_id(kind: SpaceEventKind, user_id: i64, day: NaiveDate) -> String {
    format!("{}:{user_id}:{day}", kind.as_str())
}

/// `(kind, member, day)` of an entry's id.
fn parse_news_id(id: &str) -> Option<(SpaceEventKind, i64, NaiveDate)> {
    let mut parts = id.splitn(3, ':');
    let kind = parts.next()?.parse().ok()?;
    let user_id = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    Some((kind, user_id, day))
}

/// The entries of `actions`, newest first. Days are those of `zone` (UTC when it is not known).
pub fn group_news(mut actions: Vec<SpaceAction>, zone: Option<&str>) -> Vec<SpaceNews> {
    actions.sort_by(|left, right| {
        right
            .at
            .cmp(&left.at)
            .then_with(|| right.item.asset_id.cmp(&left.item.asset_id))
    });
    let mut news: Vec<SpaceNews> = Vec::new();
    let mut positions: HashMap<(i64, SpaceEventKind, NaiveDate), usize> = HashMap::new();
    for action in actions {
        let day = local_date(action.at, zone);
        let key = (action.user.user_id, action.kind, day);
        let position = *positions.entry(key).or_insert_with(|| {
            news.push(SpaceNews {
                id: news_id(action.kind, action.user.user_id, day),
                user: action.user.clone(),
                kind: action.kind,
                count: 0,
                media_count: 0,
                day,
                last_at: action.at,
                samples: Vec::new(),
                seen: false,
                notify: false,
            });
            news.len() - 1
        });
        let entry = &mut news[position];
        entry.count += 1;
        entry.media_count += i64::from(action.item.is_media());
        if entry.samples.len() < MAX_NEWS_SAMPLES {
            entry.samples.push(action.item);
        }
    }
    news
}

impl NewsMarks {
    /// Set `seen` and `notify`. `notify`: only additions, only while the space notifies, once per person and day of
    /// this device, and only the newest entry of each person. Entries of days that have not come (somebody's clock is
    /// ahead) are told once and never stand for the newest one.
    pub fn apply(&self, news: &mut [SpaceNews], notify: bool, now: DateTime<Utc>, zone: Option<&str>) {
        let today = local_date(now, zone);
        // By person: the entries to tell, and whether the newest one that is not ahead is among them.
        let mut candidates: HashMap<i64, (Vec<usize>, bool)> = HashMap::new();
        for (index, entry) in news.iter_mut().enumerate() {
            entry.seen = self
                .seen
                .get(&entry.id)
                .is_some_and(|mark| entry.count <= mark.count && entry.last_at <= mark.last_at);
            if entry.kind == SpaceEventKind::Added {
                let (indexes, has_newest) = candidates.entry(entry.user.user_id).or_default();
                let ahead = entry.day > today;
                if ahead || !*has_newest {
                    indexes.push(index);
                }
                *has_newest |= !ahead;
            }
        }
        for (user_id, (indexes, _)) in candidates {
            let mark = self.notified.get(&user_id);
            if !notify || mark.is_some_and(|mark| local_date(mark.at, zone) == today) {
                continue;
            }
            let untold = indexes
                .into_iter()
                .find(|index| !news[*index].seen && !mark.is_some_and(|mark| mark.covers(news[*index].day)));
            if let Some(index) = untold {
                news[index].notify = true;
            }
        }
    }

    /// Write down what the client showed. Ids that are not entries are ignored; marks only move forward.
    pub fn mark(&mut self, mark: SpaceNewsMark, entries: &[SeenNews], now: DateTime<Utc>, zone: Option<&str>) {
        let today = local_date(now, zone);
        for entry in entries {
            let Some((_, user_id, day)) = parse_news_id(&entry.id) else {
                continue;
            };
            match mark {
                SpaceNewsMark::Seen => {
                    let kept = self.seen.entry(entry.id.clone()).or_insert(SeenMark {
                        count: entry.count,
                        last_at: entry.last_at,
                    });
                    kept.count = kept.count.max(entry.count);
                    kept.last_at = kept.last_at.max(entry.last_at);
                }
                SpaceNewsMark::Notified => {
                    let told = day.min(today);
                    let kept = self.notified.entry(user_id).or_insert(NotifiedMark {
                        day: told,
                        at: now,
                        ahead: BTreeSet::new(),
                    });
                    kept.day = kept.day.max(told);
                    kept.at = now;
                    if day > today {
                        kept.ahead.insert(day);
                    }
                }
            }
        }
        // A day more than the news go back: zones differ by that much.
        let oldest = (now - Duration::days(SPACE_NEWS_DAYS + 2)).date_naive();
        self.seen
            .retain(|id, _| parse_news_id(id).is_some_and(|(_, _, day)| day >= oldest));
        for kept in self.notified.values_mut() {
            kept.ahead.retain(|day| *day >= oldest);
        }
    }
}

/// The last time one member sent more than [`BULK_TRASH_ITEMS`] items to the trash within [`BULK_TRASH_HOURS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkTrash {
    /// The first of those items, never later than when this device found out; it identifies the notice and never
    /// changes.
    pub start: DateTime<Utc>,
    pub count: i64,
    /// Of those told, the ones dated after now: the clock of that member is ahead.
    #[serde(default)]
    pub ahead: i64,
    /// When this device found out.
    pub noticed_at: DateTime<Utc>,
}

/// `known` brought up to date with when that member's items were sent to the trash (`times`, in any order). What says it
/// was after `now` was now, so a clock that is ahead neither hides anything nor silences that member until then.
pub fn bulk_trash(known: Option<BulkTrash>, mut times: Vec<DateTime<Utc>>, now: DateTime<Utc>) -> Option<BulkTrash> {
    let window = Duration::hours(BULK_TRASH_HOURS);
    let dated = times.len();
    times.retain(|at| *at <= now);
    let ahead = (dated - times.len()) as i64;
    let told = known.as_ref().map_or(0, |known| known.ahead.min(ahead));
    times.sort_unstable();
    times.resize(times.len() + (ahead - told) as usize, now);
    let within = |start: DateTime<Utc>| {
        let from = times.partition_point(|at| *at < start);
        let to = times.partition_point(|at| *at < start + window);
        to - from
    };
    // Those dated after now are told with the notice whose day it still is.
    let told_with = |start: DateTime<Utc>| if now < start + window { ahead } else { told };
    let known = known.map(|known| BulkTrash {
        // What was restored since was sent there all the same.
        count: known.count.max(within(known.start) as i64 + told),
        ahead: told_with(known.start),
        ..known
    });
    // Another one starts only after the known one: the same items are not told twice.
    let from = known.as_ref().map(|known| known.start + window);
    let first = from.map_or(0, |from| times.partition_point(|at| *at < from));
    let next = times[first..].iter().find_map(|start| {
        let count = within(*start);
        (count > BULK_TRASH_ITEMS).then(|| BulkTrash {
            start: *start,
            count: count as i64,
            ahead: told_with(*start),
            noticed_at: now,
        })
    });
    next.or(known)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, day, hour, minute, 0).unwrap()
    }

    fn action(user_id: i64, kind: SpaceEventKind, at: DateTime<Utc>, asset_id: &str) -> SpaceAction {
        SpaceAction {
            user: SpacePerson {
                user_id,
                name: Some(format!("P{user_id}")),
            },
            kind,
            at,
            item: NewsItem {
                asset_id: asset_id.to_owned(),
                kind: AssetKind::Image,
                name: format!("{asset_id}.jpg"),
                folder_id: None,
            },
        }
    }

    fn added(user_id: i64, at: DateTime<Utc>, asset_id: &str) -> SpaceAction {
        action(user_id, SpaceEventKind::Added, at, asset_id)
    }

    fn shown(entry: &SpaceNews) -> SeenNews {
        SeenNews {
            id: entry.id.clone(),
            count: entry.count,
            last_at: entry.last_at,
        }
    }

    const BOGOTA: Option<&str> = Some("America/Bogota");

    #[test]
    #[cfg_attr(windows, ignore = "the engine finds no time zone database on Windows")]
    fn entries_group_by_person_kind_and_local_day() {
        let actions = vec![
            // 23:30 of the 1st in Bogotá.
            added(2, at(2, 4, 30), "late"),
            added(2, at(2, 15, 0), "noon"),
            added(2, at(2, 15, 1), "after"),
            added(3, at(2, 15, 2), "other"),
            action(2, SpaceEventKind::Trashed, at(2, 16, 0), "gone"),
        ];
        let news = group_news(actions, BOGOTA);
        let summary: Vec<(&str, i64)> = news.iter().map(|entry| (entry.id.as_str(), entry.count)).collect();
        assert_eq!(
            summary,
            [
                ("trashed:2:2026-03-02", 1),
                ("added:3:2026-03-02", 1),
                ("added:2:2026-03-02", 2),
                ("added:2:2026-03-01", 1),
            ]
        );
        let samples: Vec<&str> = news[2].samples.iter().map(|item| item.asset_id.as_str()).collect();
        assert_eq!(samples, ["after", "noon"]);
        assert_eq!(news[2].last_at, at(2, 15, 1));
    }

    #[test]
    fn photos_and_videos_are_counted_apart_and_change_no_mark() {
        let mut note = added(2, at(2, 9, 0), "note");
        note.item.kind = AssetKind::Document;
        let mut news = group_news(vec![added(2, at(2, 10, 0), "photo"), note.clone()], None);
        assert_eq!((news[0].count, news[0].media_count), (2, 1));
        assert_eq!(group_news(vec![note], None)[0].media_count, 0);
        // What was shown is still told by `count` and `last_at` alone.
        let mut marks = NewsMarks::default();
        marks.mark(SpaceNewsMark::Seen, &[shown(&news[0])], at(2, 11, 0), None);
        news[0].media_count = 2;
        marks.apply(&mut news, true, at(2, 11, 0), None);
        assert!(news[0].seen);
    }

    #[test]
    fn samples_are_capped_and_the_count_is_not() {
        let actions = (0..120).map(|n| added(2, at(2, 10, 0), &format!("a{n:03}"))).collect();
        let news = group_news(actions, None);
        assert_eq!((news[0].count, news[0].samples.len()), (120, MAX_NEWS_SAMPLES));
    }

    #[test]
    fn what_was_seen_is_news_again_only_when_it_grows() {
        let mut marks = NewsMarks::default();
        let mut news = group_news(vec![added(2, at(2, 10, 0), "a")], None);
        marks.mark(SpaceNewsMark::Seen, &[shown(&news[0])], at(2, 11, 0), None);
        marks.apply(&mut news, true, at(2, 11, 0), None);
        assert!(news[0].seen && !news[0].notify);
        // An item from earlier that day arrives late.
        let mut news = group_news(vec![added(2, at(2, 10, 0), "a"), added(2, at(2, 9, 0), "b")], None);
        marks.apply(&mut news, true, at(2, 12, 0), None);
        assert!(!news[0].seen && news[0].notify);
    }

    #[test]
    fn one_notification_per_person_and_day() {
        let mut marks = NewsMarks::default();
        let mut actions = vec![
            added(2, at(1, 10, 0), "old"),
            added(2, at(2, 10, 0), "a"),
            added(3, at(2, 9, 0), "b"),
            action(4, SpaceEventKind::Trashed, at(2, 9, 0), "c"),
        ];
        let due = |marks: &NewsMarks, actions: &[SpaceAction], notify: bool, now| -> Vec<String> {
            let mut news = group_news(actions.to_vec(), None);
            marks.apply(&mut news, notify, now, None);
            news.into_iter()
                .filter(|entry| entry.notify)
                .map(|entry| entry.id)
                .collect()
        };
        assert!(
            due(&marks, &actions, false, at(2, 11, 0)).is_empty(),
            "the space is silent"
        );
        assert_eq!(
            due(&marks, &actions, true, at(2, 11, 0)),
            ["added:2:2026-03-02", "added:3:2026-03-02"]
        );
        let told = SeenNews {
            id: "added:2:2026-03-02".into(),
            count: 1,
            last_at: at(2, 10, 0),
        };
        marks.mark(SpaceNewsMark::Notified, &[told], at(2, 11, 0), None);
        // The marks survive a restart.
        let marks: NewsMarks = serde_json::from_str(&serde_json::to_string(&marks).unwrap()).unwrap();
        actions.push(added(2, at(2, 12, 0), "more"));
        assert_eq!(due(&marks, &actions, true, at(2, 13, 0)), ["added:3:2026-03-02"]);
        assert_eq!(
            due(&marks, &actions, true, at(3, 9, 0)),
            ["added:3:2026-03-02"],
            "neither that day nor the one before is told again"
        );
        actions.push(added(2, at(3, 10, 0), "next"));
        assert!(due(&marks, &actions, true, at(3, 11, 0)).contains(&"added:2:2026-03-03".to_string()));
    }

    #[test]
    fn a_clock_that_is_ahead_is_told_once_and_silences_nobody() {
        let mut marks = NewsMarks::default();
        let wrong = added(2, at(25, 10, 0), "wrong");
        // Announces what is due, as a client does.
        let mut told = |actions: &[SpaceAction], now| -> Vec<String> {
            let mut news = group_news(actions.to_vec(), None);
            marks.apply(&mut news, true, now, None);
            news.retain(|entry| entry.notify);
            let shown: Vec<SeenNews> = news.iter().map(shown).collect();
            marks.mark(SpaceNewsMark::Notified, &shown, now, None);
            marks = serde_json::from_str(&serde_json::to_string(&marks).unwrap()).unwrap();
            news.into_iter().map(|entry| entry.id).collect()
        };
        let mut actions = vec![wrong];
        assert_eq!(told(&actions, at(2, 9, 0)), ["added:2:2026-03-25"]);
        assert!(told(&actions, at(3, 9, 0)).is_empty(), "told already");
        actions.push(added(2, at(4, 8, 0), "right"));
        assert_eq!(told(&actions, at(4, 9, 0)), ["added:2:2026-03-04"]);
        assert!(told(&actions, at(5, 9, 0)).is_empty());
        actions.push(added(2, at(6, 8, 0), "again"));
        assert_eq!(told(&actions, at(6, 9, 0)), ["added:2:2026-03-06"]);
        assert!(told(&actions, at(26, 9, 0)).is_empty(), "that day came and it was told");
    }

    #[test]
    fn a_bulk_with_a_clock_that_is_ahead_is_told_now_and_hides_no_other() {
        let ahead = vec![at(25, 0, 0); 201];
        let first = bulk_trash(None, ahead.clone(), at(2, 0, 0)).unwrap();
        assert_eq!((first.start, first.count, first.ahead), (at(2, 0, 0), 201, 201));
        let later = bulk_trash(Some(first.clone()), ahead.clone(), at(4, 0, 0)).unwrap();
        assert_eq!(later, first, "the same items are not told every day");
        let grown = bulk_trash(Some(first.clone()), vec![at(25, 0, 0); 500], at(2, 1, 0)).unwrap();
        assert_eq!((grown.start, grown.count, grown.ahead), (first.start, 500, 500));

        let mut times = ahead;
        times.extend(vec![at(5, 0, 0); 250]);
        let next = bulk_trash(Some(first), times, at(5, 1, 0)).unwrap();
        assert_eq!((next.start, next.count), (at(5, 0, 0), 250));
        // An hour ahead: once it comes, they are the same ones.
        let soon = bulk_trash(None, vec![at(7, 1, 0); 300], at(7, 0, 0)).unwrap();
        let same = bulk_trash(Some(soon.clone()), vec![at(7, 1, 0); 300], at(7, 2, 0)).unwrap();
        assert_eq!((same.start, same.count, same.ahead), (soon.start, 300, 0));
    }

    #[test]
    fn unknown_ids_are_ignored_and_old_marks_dropped() {
        let mut marks = NewsMarks::default();
        let entry = |id: &str| SeenNews {
            id: id.into(),
            count: 1,
            last_at: at(1, 0, 0),
        };
        let entries = [
            entry("nonsense"),
            entry("added:2:2025-01-01"),
            entry("added:2:2026-03-01"),
        ];
        marks.mark(SpaceNewsMark::Seen, &entries, at(2, 0, 0), None);
        assert_eq!(marks.seen.keys().collect::<Vec<_>>(), ["added:2:2026-03-01"]);
    }

    #[test]
    fn only_more_than_two_hundred_within_a_day_is_bulk() {
        let spread = |count: usize, start: DateTime<Utc>, step: Duration| -> Vec<DateTime<Utc>> {
            (0..count).map(|n| start + step * n as i32).collect()
        };
        let minute = Duration::minutes(1);
        assert_eq!(bulk_trash(None, Vec::new(), at(2, 0, 0)), None);
        assert_eq!(bulk_trash(None, spread(200, at(1, 0, 0), minute), at(2, 0, 0)), None);
        assert_eq!(
            bulk_trash(None, spread(400, at(1, 0, 0), minute * 10), at(9, 0, 0)),
            None,
            "144 a day"
        );
        let first = bulk_trash(None, spread(201, at(1, 0, 0), minute), at(2, 0, 0)).unwrap();
        assert_eq!((first.start, first.count), (at(1, 0, 0), 201));
    }

    #[test]
    fn a_known_bulk_grows_without_being_told_again() {
        let known = BulkTrash {
            start: at(1, 0, 0),
            count: 201,
            ahead: 0,
            noticed_at: at(1, 1, 0),
        };
        let more = bulk_trash(Some(known.clone()), vec![at(1, 2, 0); 500], at(1, 3, 0)).unwrap();
        assert_eq!(
            (more.start, more.count, more.noticed_at),
            (known.start, 500, known.noticed_at)
        );
        assert_eq!(
            bulk_trash(Some(known.clone()), Vec::new(), at(1, 4, 0)),
            Some(known.clone())
        );
        let next = bulk_trash(Some(known), vec![at(4, 0, 0); 250], at(4, 1, 0)).unwrap();
        assert_eq!((next.start, next.noticed_at), (at(4, 0, 0), at(4, 1, 0)));
    }
}
