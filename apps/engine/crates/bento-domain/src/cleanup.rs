//! Guided cleanup ("Limpieza"): what the Photos library could do without, grouped for review.
//!
//! Three reviews: near-identical photos (a 64-bit difference hash of each thumbnail, grouped by Hamming distance),
//! screenshots older than a month (grouped by local month) and the largest videos. Each group suggests a selection
//! the person reviews before anything moves to the trash; favorites are never suggested.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Duration, Utc};

use crate::errors::DomainError;

crate::str_enum! {
    pub enum CleanupKind {
        Similar = "similar",
        Screenshots = "screenshots",
        LargeVideos = "large_videos",
    }
}

/// Side of the grey grid a difference hash is computed from: `DHASH_WIDTH` × `DHASH_HEIGHT` luma values, row-major.
pub const DHASH_WIDTH: usize = 9;
pub const DHASH_HEIGHT: usize = 8;

/// Two photos at most this many differing bits apart are near-identical (re-sends, re-encodes, light edits and most
/// burst shots). Tuned by the tests here and in `bento-adapters` (`media/perceptual_hash.rs`).
pub const SIMILAR_MAX_DISTANCE: u32 = 7;

/// Screenshots younger than this many days are left out of the review: they may still be in use.
pub const SCREENSHOT_MIN_AGE_DAYS: i64 = 30;

/// A photo or video the cleanup may suggest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupCandidate {
    pub asset_id: String,
    /// Difference hash of the thumbnail (similar photos only); `None` while it is not known.
    pub dhash: Option<u64>,
    pub size_bytes: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub favorite: bool,
    /// Local capture time (`YYYY-MM-DDTHH:MM:SS`), sortable as text.
    pub taken_local: Option<String>,
}

impl CleanupCandidate {
    fn pixels(&self) -> i64 {
        self.width.unwrap_or(0).max(0) * self.height.unwrap_or(0).max(0)
    }
}

/// One reviewable group. `asset_ids` keeps the order to show them in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupGroup {
    /// Stable within a review: the local month (`YYYY-MM`) of a screenshots group, the kept photo of a similar one.
    pub key: String,
    pub asset_ids: Vec<String>,
    /// The suggested photo to keep (similar photos only).
    pub keep_asset_id: Option<String>,
    /// Suggested for the trash: never a favorite, never the kept photo.
    pub selected_asset_ids: Vec<String>,
    pub total_bytes: i64,
    pub selected_bytes: i64,
}

impl CleanupGroup {
    fn new(key: String, members: &[&CleanupCandidate], keep: Option<&str>, preselect: bool) -> Self {
        let selected: Vec<&&CleanupCandidate> = members
            .iter()
            .filter(|member| preselect && !member.favorite && Some(member.asset_id.as_str()) != keep)
            .collect();
        CleanupGroup {
            key,
            asset_ids: members.iter().map(|member| member.asset_id.clone()).collect(),
            keep_asset_id: keep.map(str::to_string),
            selected_asset_ids: selected.iter().map(|member| member.asset_id.clone()).collect(),
            total_bytes: members.iter().map(|member| member.size_bytes.max(0)).sum(),
            selected_bytes: selected.iter().map(|member| member.size_bytes.max(0)).sum(),
        }
    }
}

/// The difference hash of a 9×8 grey grid: bit `y * 8 + x` is set when the pixel is darker than its right neighbour.
pub fn dhash_from_luma(luma: &[u8]) -> Result<u64, DomainError> {
    if luma.len() != DHASH_WIDTH * DHASH_HEIGHT {
        return Err(DomainError::invalid("A difference hash needs a 9x8 grey grid"));
    }
    let mut hash = 0u64;
    for y in 0..DHASH_HEIGHT {
        for x in 0..DHASH_WIDTH - 1 {
            let at = y * DHASH_WIDTH + x;
            if luma[at] < luma[at + 1] {
                hash |= 1 << (y * (DHASH_WIDTH - 1) + x);
            }
        }
    }
    Ok(hash)
}

pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Index of the photo to keep: a favorite first, then the most pixels, the biggest file, the oldest capture, the
/// smallest id (so the choice is stable).
pub fn keep_choice(members: &[&CleanupCandidate]) -> Option<usize> {
    (0..members.len()).min_by(|&a, &b| {
        let (a, b) = (members[a], members[b]);
        b.favorite
            .cmp(&a.favorite)
            .then(b.pixels().cmp(&a.pixels()))
            .then(b.size_bytes.cmp(&a.size_bytes))
            .then(taken_order(a).cmp(&taken_order(b)))
            .then(a.asset_id.cmp(&b.asset_id))
    })
}

/// Unknown capture times sort after known ones.
fn taken_order(candidate: &CleanupCandidate) -> (bool, &str) {
    match candidate.taken_local.as_deref() {
        Some(taken) => (false, taken),
        None => (true, ""),
    }
}

struct DisjointSets {
    parent: Vec<usize>,
}

impl DisjointSets {
    fn new(size: usize) -> Self {
        Self {
            parent: (0..size).collect(),
        }
    }

    fn root(&mut self, mut item: usize) -> usize {
        while self.parent[item] != item {
            self.parent[item] = self.parent[self.parent[item]];
            item = self.parent[item];
        }
        item
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        if a != b {
            self.parent[a.max(b)] = a.min(b);
        }
    }
}

/// Indexes of the candidates (with a hash) that are at most `max_distance` bits from another one, as groups of two
/// or more. Two hashes that close agree on at least one of `max_distance + 1` bands of bits (pigeonhole), so only
/// candidates that share a band value are compared: near-linear on real libraries instead of every pair.
pub fn similar_index_groups(candidates: &[CleanupCandidate], max_distance: u32) -> Vec<Vec<usize>> {
    let hashed: Vec<(usize, u64)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| candidate.dhash.map(|hash| (index, hash)))
        .collect();
    let bands = (max_distance as usize + 1).min(64);
    let mut sets = DisjointSets::new(candidates.len());
    for band in 0..bands {
        let start = band * 64 / bands;
        let end = (band + 1) * 64 / bands;
        let mask = if end - start == 64 {
            u64::MAX
        } else {
            (1u64 << (end - start)) - 1
        };
        let mut buckets: HashMap<u64, Vec<(usize, u64)>> = HashMap::new();
        for &(index, hash) in &hashed {
            buckets.entry((hash >> start) & mask).or_default().push((index, hash));
        }
        for bucket in buckets.values() {
            for (position, &(a, hash_a)) in bucket.iter().enumerate() {
                for &(b, hash_b) in &bucket[position + 1..] {
                    if hamming_distance(hash_a, hash_b) <= max_distance {
                        sets.join(a, b);
                    }
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &(index, _) in &hashed {
        let root = sets.root(index);
        groups.entry(root).or_default().push(index);
    }
    groups.into_values().filter(|group| group.len() > 1).collect()
}

/// Near-identical photos, newest group first. Each group keeps one photo ([`keep_choice`]) and suggests the others
/// that are not favorites.
pub fn similar_groups(candidates: &[CleanupCandidate], max_distance: u32) -> Vec<CleanupGroup> {
    let mut groups: Vec<(String, CleanupGroup)> = similar_index_groups(candidates, max_distance)
        .into_iter()
        .filter_map(|indexes| {
            let mut members: Vec<&CleanupCandidate> = indexes.iter().map(|&index| &candidates[index]).collect();
            members.sort_by(|a, b| taken_order(a).cmp(&taken_order(b)).then(a.asset_id.cmp(&b.asset_id)));
            let keep = members[keep_choice(&members)?].asset_id.clone();
            let newest = members
                .iter()
                .filter_map(|member| member.taken_local.clone())
                .max()
                .unwrap_or_default();
            Some((newest, CleanupGroup::new(keep.clone(), &members, Some(&keep), true)))
        })
        .collect();
    groups.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.key.cmp(&b.1.key)));
    groups.into_iter().map(|(_, group)| group).collect()
}

/// Screenshots by local month (`YYYY-MM`), newest month and newest screenshot first; all suggested but favorites.
/// One without a capture time goes to the `unknown` group, last.
pub fn screenshot_groups(candidates: &[CleanupCandidate]) -> Vec<CleanupGroup> {
    let mut months: BTreeMap<String, Vec<&CleanupCandidate>> = BTreeMap::new();
    for candidate in candidates {
        let month = candidate
            .taken_local
            .as_deref()
            .and_then(|taken| taken.get(..7))
            .unwrap_or("unknown")
            .to_string();
        months.entry(month).or_default().push(candidate);
    }
    let mut groups: Vec<CleanupGroup> = months
        .into_iter()
        .rev()
        .map(|(month, mut members)| {
            members.sort_by(|a, b| taken_order(b).cmp(&taken_order(a)).then(b.asset_id.cmp(&a.asset_id)));
            CleanupGroup::new(month, &members, None, true)
        })
        .collect();
    // `unknown` sorts after the digits, so it comes first in reverse: move it to the end.
    if let Some(position) = groups.iter().position(|group| group.key == "unknown") {
        let unknown = groups.remove(position);
        groups.push(unknown);
    }
    groups
}

/// The biggest videos first, in one group with nothing suggested: the person picks.
pub fn large_video_groups(candidates: &[CleanupCandidate]) -> Vec<CleanupGroup> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut members: Vec<&CleanupCandidate> = candidates.iter().collect();
    members.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes).then(a.asset_id.cmp(&b.asset_id)));
    vec![CleanupGroup::new(
        CleanupKind::LargeVideos.as_str().to_string(),
        &members,
        None,
        false,
    )]
}

/// The `taken_local` bound of the screenshots review: [`SCREENSHOT_MIN_AGE_DAYS`] before `now` (the hours a time
/// zone moves it do not matter at that age).
pub fn screenshot_cutoff(now: DateTime<Utc>) -> String {
    (now - Duration::days(SCREENSHOT_MIN_AGE_DAYS))
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

/// The first groups that hold at most `max_assets` assets in all (at least the first group, whole), and whether some
/// were left out.
pub fn first_groups(groups: Vec<CleanupGroup>, max_assets: usize) -> (Vec<CleanupGroup>, bool) {
    let mut kept = Vec::new();
    let mut count = 0;
    let total = groups.len();
    for group in groups {
        if !kept.is_empty() && count + group.asset_ids.len() > max_assets {
            break;
        }
        count += group.asset_ids.len();
        kept.push(group);
    }
    let truncated = kept.len() < total;
    (kept, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: &str, dhash: Option<u64>) -> CleanupCandidate {
        CleanupCandidate {
            asset_id: id.to_string(),
            dhash,
            size_bytes: 1_000,
            width: Some(4000),
            height: Some(3000),
            favorite: false,
            taken_local: Some(format!("2026-05-01T10:00:{:02}", id.len())),
        }
    }

    fn flip(hash: u64, bits: &[u32]) -> u64 {
        bits.iter().fold(hash, |hash, bit| hash ^ (1 << bit))
    }

    #[test]
    fn dhash_sets_a_bit_where_the_right_neighbour_is_brighter() {
        let gradient: Vec<u8> = (0..72).map(|index| (index % 9) as u8 * 20).collect();
        assert_eq!(dhash_from_luma(&gradient).unwrap(), u64::MAX);
        let reversed: Vec<u8> = gradient.iter().map(|value| 255 - value).collect();
        assert_eq!(dhash_from_luma(&reversed).unwrap(), 0);
        assert_eq!(dhash_from_luma(&[0; 72]).unwrap(), 0);
        let mut one = vec![0u8; 72];
        one[DHASH_WIDTH + 1] = 9; // row 1, x = 0 is darker than x = 1
        assert_eq!(dhash_from_luma(&one).unwrap(), 1 << 8);
        assert!(dhash_from_luma(&[0; 64]).is_err());
    }

    #[test]
    fn hamming_distance_counts_differing_bits() {
        assert_eq!(hamming_distance(0, 0), 0);
        assert_eq!(hamming_distance(0, u64::MAX), 64);
        assert_eq!(hamming_distance(0b1011, 0b0010), 2);
    }

    #[test]
    fn near_hashes_group_and_far_ones_do_not() {
        let base = 0x9f3a_5c71_e204_b68d;
        let candidates = vec![
            candidate("a", Some(base)),
            candidate("bb", Some(flip(base, &[0, 17, 33, 60]))),
            candidate("ccc", Some(flip(base, &[1, 2, 3, 4, 5, 6, 7]))),
            candidate("dddd", Some(!base)),
            candidate("eeeee", None),
            candidate("ffffff", Some(flip(!base, &[63]))),
            candidate("g", Some(flip(base, &[8, 9, 10, 11, 12, 13, 14, 15]))),
        ];
        let groups = similar_index_groups(&candidates, SIMILAR_MAX_DISTANCE);
        assert_eq!(groups, vec![vec![0, 1, 2], vec![3, 5]]);
    }

    #[test]
    fn banding_finds_every_pair_a_full_scan_finds() {
        // A deterministic pseudo-random library with planted near-duplicates.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut candidates = Vec::new();
        for index in 0..400 {
            let hash = next();
            candidates.push(candidate(&format!("p{index}"), Some(hash)));
            if index % 7 == 0 {
                let bits: Vec<u32> = (0..index % 8).map(|_| (next() % 64) as u32).collect();
                candidates.push(candidate(&format!("d{index}"), Some(flip(hash, &bits))));
            }
        }
        let mut expected = DisjointSets::new(candidates.len());
        for a in 0..candidates.len() {
            for b in a + 1..candidates.len() {
                if hamming_distance(candidates[a].dhash.unwrap(), candidates[b].dhash.unwrap()) <= SIMILAR_MAX_DISTANCE
                {
                    expected.join(a, b);
                }
            }
        }
        let mut expected_groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for index in 0..candidates.len() {
            let root = expected.root(index);
            expected_groups.entry(root).or_default().push(index);
        }
        let expected: Vec<Vec<usize>> = expected_groups.into_values().filter(|group| group.len() > 1).collect();
        assert!(expected.len() >= 50);
        assert_eq!(similar_index_groups(&candidates, SIMILAR_MAX_DISTANCE), expected);
    }

    #[test]
    fn the_kept_photo_is_a_favorite_then_the_largest_then_the_oldest() {
        let mut small = candidate("small", Some(1));
        small.width = Some(1000);
        small.height = Some(750);
        let mut big_new = candidate("big_new", Some(1));
        big_new.taken_local = Some("2026-05-02T00:00:00".into());
        let mut big_old = candidate("big_old", Some(1));
        big_old.taken_local = Some("2026-05-01T00:00:00".into());
        assert_eq!(keep_choice(&[&small, &big_new, &big_old]), Some(2));
        small.favorite = true;
        assert_eq!(keep_choice(&[&small, &big_new, &big_old]), Some(0));
        assert_eq!(keep_choice(&[]), None);
    }

    #[test]
    fn similar_groups_never_suggest_favorites_or_the_kept_photo() {
        let mut favorite = candidate("fav", Some(7));
        favorite.favorite = true;
        favorite.width = Some(10);
        let mut best = candidate("best", Some(7));
        best.size_bytes = 5_000;
        let other = candidate("other", Some(6));
        let groups = similar_groups(&[favorite, best, other], SIMILAR_MAX_DISTANCE);
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group.keep_asset_id.as_deref(), Some("fav"));
        assert_eq!(group.selected_asset_ids, vec!["best", "other"]);
        assert_eq!(group.selected_bytes, 6_000);
        assert_eq!(group.total_bytes, 7_000);
    }

    #[test]
    fn similar_groups_come_newest_first() {
        let mut old = vec![candidate("o1", Some(0)), candidate("o2", Some(1))];
        for item in &mut old {
            item.taken_local = Some("2020-01-01T00:00:00".into());
        }
        let mut new = vec![candidate("n1", Some(u64::MAX)), candidate("n2", Some(u64::MAX - 1))];
        for item in &mut new {
            item.taken_local = Some("2026-01-01T00:00:00".into());
        }
        let all: Vec<CleanupCandidate> = old.into_iter().chain(new).collect();
        let keys: Vec<String> = similar_groups(&all, SIMILAR_MAX_DISTANCE)
            .into_iter()
            .map(|group| group.asset_ids.join(","))
            .collect();
        assert_eq!(keys, vec!["n1,n2", "o1,o2"]);
    }

    #[test]
    fn screenshots_group_by_month_newest_first_and_skip_favorites() {
        let shot = |id: &str, taken: Option<&str>, favorite: bool| CleanupCandidate {
            taken_local: taken.map(str::to_string),
            favorite,
            ..candidate(id, None)
        };
        let groups = screenshot_groups(&[
            shot("a", Some("2026-03-02T10:00:00"), false),
            shot("b", Some("2026-05-10T10:00:00"), false),
            shot("c", Some("2026-03-20T10:00:00"), true),
            shot("d", None, false),
        ]);
        let summary: Vec<(String, Vec<String>, Vec<String>)> = groups
            .into_iter()
            .map(|group| (group.key, group.asset_ids, group.selected_asset_ids))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("2026-05".into(), vec!["b".into()], vec!["b".into()]),
                ("2026-03".into(), vec!["c".into(), "a".into()], vec!["a".into()]),
                ("unknown".into(), vec!["d".into()], vec!["d".into()]),
            ]
        );
    }

    #[test]
    fn the_screenshot_cutoff_is_thirty_days_back() {
        let now = DateTime::parse_from_rfc3339("2026-12-28T05:06:07Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(screenshot_cutoff(now), "2026-11-28T05:06:07");
    }

    #[test]
    fn first_groups_cap_the_assets_but_keep_one_group_whole() {
        let group = |size: usize| CleanupGroup {
            key: size.to_string(),
            asset_ids: (0..size).map(|index| index.to_string()).collect(),
            keep_asset_id: None,
            selected_asset_ids: Vec::new(),
            total_bytes: 0,
            selected_bytes: 0,
        };
        let (kept, truncated) = first_groups(vec![group(3), group(2), group(4)], 6);
        assert_eq!(kept.len(), 2);
        assert!(truncated);
        let (kept, truncated) = first_groups(vec![group(9)], 6);
        assert_eq!((kept.len(), truncated), (1, false));
        assert_eq!(first_groups(Vec::new(), 6), (Vec::new(), false));
    }

    #[test]
    fn large_videos_sort_by_size_with_nothing_suggested() {
        let video = |id: &str, size: i64| CleanupCandidate {
            size_bytes: size,
            ..candidate(id, None)
        };
        let groups = large_video_groups(&[video("s", 10), video("l", 900), video("m", 50)]);
        assert_eq!(groups[0].asset_ids, vec!["l", "m", "s"]);
        assert!(groups[0].selected_asset_ids.is_empty());
        assert_eq!(groups[0].total_bytes, 960);
        assert!(large_video_groups(&[]).is_empty());
    }
}
