//! Port of `bento/domain/sync_merge.py`.
//!
//! Deterministic merge rules that need more than per-field last-writer-wins.

use std::collections::HashMap;

pub const DEFAULT_CYCLE_LIMIT: usize = 100_000;

/// Folders on the parent loop reachable from `start`, or `None` when the chain ends at the root.
pub fn find_folder_cycle(
    start: &str,
    mut parent_of: impl FnMut(&str) -> Option<String>,
    limit: usize,
) -> Option<Vec<String>> {
    let mut path: Vec<String> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    let mut current: Option<String> = Some(start.to_string());
    while let Some(folder_id) = current {
        if path.len() > limit {
            break;
        }
        if let Some(&index) = position.get(&folder_id) {
            return Some(path[index..].to_vec());
        }
        position.insert(folder_id.clone(), path.len());
        current = parent_of(&folder_id);
        path.push(folder_id);
    }
    None
}

/// The folder that moves to the root: the one whose `parent_id` was written last (HLC, then id).
///
/// Every device sees the same parent values and clocks on the loop once the same ops are applied, so they all
/// pick the same folder regardless of the order in which they received the moves.
pub fn cycle_breaker<'a>(cycle: &'a [String], parent_clocks: &HashMap<String, String>) -> Option<&'a str> {
    let key = |folder_id: &'a String| {
        (
            parent_clocks.get(folder_id).map_or("", String::as_str),
            folder_id.as_str(),
        )
    };
    let mut best: Option<&'a String> = None;
    for folder_id in cycle {
        // Python `max` keeps the first of equal keys.
        if best.is_none_or(|current| key(folder_id) > key(current)) {
            best = Some(folder_id);
        }
    }
    best.map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parents(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn finds_the_loop_reachable_from_a_folder() {
        let tree = parents(&[("a", "b"), ("b", "c"), ("c", "b")]);
        let cycle = find_folder_cycle("a", |id| tree.get(id).cloned(), DEFAULT_CYCLE_LIMIT);
        assert_eq!(cycle, Some(vec!["b".to_string(), "c".to_string()]));
        let rooted = parents(&[("a", "b")]);
        assert_eq!(
            find_folder_cycle("a", |id| rooted.get(id).cloned(), DEFAULT_CYCLE_LIMIT),
            None
        );
        let self_loop = parents(&[("a", "a")]);
        assert_eq!(
            find_folder_cycle("a", |id| self_loop.get(id).cloned(), DEFAULT_CYCLE_LIMIT),
            Some(vec!["a".into()])
        );
    }

    #[test]
    fn the_last_written_parent_breaks_the_cycle() {
        let cycle = vec!["b".to_string(), "c".to_string()];
        let clocks = parents(&[
            ("b", "0000000000000002-000000-dev_a"),
            ("c", "0000000000000001-000000-dev_a"),
        ]);
        assert_eq!(cycle_breaker(&cycle, &clocks), Some("b"));
        assert_eq!(cycle_breaker(&cycle, &HashMap::new()), Some("c"));
        assert_eq!(cycle_breaker(&[], &clocks), None);
    }
}
