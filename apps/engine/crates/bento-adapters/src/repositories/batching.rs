//! Port of `bento/adapters/repositories/batching.py`: bounded `IN (...)` helpers for batch repository queries.

use std::collections::{BTreeSet, HashSet};

use rusqlite::types::Value;

/// Well below SQLite's bound-parameter limit.
pub const IN_CHUNK_SIZE: usize = 500;

/// Distinct `values` (first occurrence order) in chunks of at most `IN_CHUNK_SIZE`.
pub fn chunks<S: AsRef<str>>(values: &[S]) -> Vec<Vec<String>> {
    let mut seen = HashSet::new();
    let unique: Vec<String> = values
        .iter()
        .map(|value| value.as_ref().to_string())
        .filter(|value| seen.insert(value.clone()))
        .collect();
    unique.chunks(IN_CHUNK_SIZE).map(<[String]>::to_vec).collect()
}

/// `?, ?, ?` for `count` parameters.
pub fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

/// Bind values of a chunk of ids.
pub fn text_values<S: AsRef<str>>(values: &[S]) -> Vec<Value> {
    values
        .iter()
        .map(|value| Value::Text(value.as_ref().to_string()))
        .collect()
}

/// `column IN (?, ...)` with its bind values.
pub fn in_condition<S: AsRef<str>>(column: &str, values: &[S]) -> (String, Vec<Value>) {
    (
        format!("{column} IN ({})", placeholders(values.len())),
        text_values(values),
    )
}

/// WHERE clauses covering `parent_ids` in bounded chunks of ascending ids (so per-chunk `ORDER BY column` results
/// concatenate in global order); `None` matches the Drive root and comes first.
pub fn parent_conditions(column: &str, parent_ids: &[Option<String>]) -> Vec<(String, Vec<Value>)> {
    let ids: Vec<String> = parent_ids
        .iter()
        .flatten()
        .cloned()
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    let include_root = ids.len() < parent_ids.len();
    let mut groups = chunks(&ids);
    if groups.is_empty() {
        groups.push(Vec::new());
    }
    let mut conditions = Vec::new();
    for (index, group) in groups.into_iter().enumerate() {
        let mut clauses = Vec::new();
        let mut params = Vec::new();
        if !group.is_empty() {
            let (clause, values) = in_condition(column, &group);
            clauses.push(clause);
            params.extend(values);
        }
        if include_root && index == 0 {
            clauses.push(format!("{column} IS NULL"));
        }
        if !clauses.is_empty() {
            conditions.push((format!("({})", clauses.join(" OR ")), params));
        }
    }
    conditions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_distinct_and_bounded() {
        let values: Vec<String> = (0..1203).map(|i| format!("id{}", i % 1100)).collect();
        let groups = chunks(&values);
        assert_eq!(groups.iter().map(Vec::len).collect::<Vec<_>>(), vec![500, 500, 100]);
        assert_eq!(groups[0][0], "id0");
    }

    #[test]
    fn parent_conditions_put_the_root_first() {
        let conditions = parent_conditions("parent_id", &[Some("b".into()), None, Some("a".into())]);
        assert_eq!(conditions.len(), 1);
        assert_eq!(conditions[0].0, "(parent_id IN (?, ?) OR parent_id IS NULL)");
        assert_eq!(conditions[0].1, vec![Value::Text("a".into()), Value::Text("b".into())]);
        assert_eq!(parent_conditions("p", &[None])[0].0, "(p IS NULL)");
        assert!(parent_conditions("p", &[]).is_empty());
    }
}
