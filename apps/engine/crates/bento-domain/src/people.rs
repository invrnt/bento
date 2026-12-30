//! People (`docs/design/people.md`): the faces found in a photo, the synced `asset_index.faces` field that carries
//! them, and the deterministic grouping that every device runs over the same faces, people and corrections.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::errors::DomainError;
use crate::ids::is_entity_id;
use crate::sync_codec::{decode_vector, encode_vector};

/// The detector and embedding pair that produced a face. Faces of another model are never grouped together.
pub const FACES_MODEL: &str = "yunet-2026may+sface-2021dec";
/// SFace embedding size.
pub const FACE_DIMS: usize = 128;
/// At most this many faces of one photo are kept (crowds): the largest ones.
pub const MAX_FACES_PER_ASSET: usize = 64;
/// A face joins a group when `1 − average cosine similarity` to its members is at most this.
pub const JOIN_DISTANCE: f32 = 0.45;
/// Two groups merge when their average-linkage distance is at most this.
pub const MERGE_DISTANCE: f32 = 0.50;
/// Faces whose shorter side is under this many pixels of the analyzed image are kept but never grouped.
pub const MIN_GROUPED_FACE_PX: f32 = 48.0;
/// Faces whose detector score is under this are kept but never grouped.
pub const MIN_GROUPED_SCORE: f32 = 0.75;
/// Unnamed groups with fewer faces are not listed (strangers in the background).
pub const MIN_LISTED_GROUP_FACES: usize = 3;
/// Prefix of the id of a group nobody has named yet.
pub const UNNAMED_GROUP_PREFIX: &str = "grp_";
/// Longest person name.
pub const MAX_NAME_CHARS: usize = 120;

crate::str_enum! {
    /// A correction: the face is (or is not) this person.
    pub enum Verdict {
        Is = "is",
        IsNot = "is_not",
    }
}

/// One face found in a photo. `bbox` (`[x, y, w, h]`) and `landmarks` are fractions of the analyzed image.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedFace {
    pub bbox: [f32; 4],
    pub landmarks: [[f32; 2]; 5],
    pub score: f32,
    pub sharpness: f32,
    /// Too small or too uncertain to group (kept for a later model).
    pub small: bool,
    /// Unit-length embedding of `FACE_DIMS` values.
    pub vector: Vec<f32>,
}

/// Whether a face found at `min_side_px` pixels (shorter side) with `score` is good enough to group.
pub fn is_small_face(min_side_px: f32, score: f32) -> bool {
    min_side_px < MIN_GROUPED_FACE_PX || score < MIN_GROUPED_SCORE
}

/// The faces of one photo as one analysis left them: the `asset_index.faces` field.
#[derive(Debug, Clone, PartialEq)]
pub struct FacesRecord {
    pub model: String,
    pub items: Vec<DetectedFace>,
}

fn round4(value: f32) -> f64 {
    (f64::from(value) * 10_000.0).round() / 10_000.0
}

impl FacesRecord {
    /// The wire value: `{"model", "items": [{"box", "lm", "score", "sharp", "small", "vec"}]}`.
    pub fn to_field(&self) -> Value {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|face| {
                let vector: Vec<f64> = face.vector.iter().map(|v| f64::from(*v)).collect();
                json!({
                    "box": face.bbox.map(round4),
                    "lm": face.landmarks.map(|point| point.map(round4)),
                    "score": round4(face.score),
                    "sharp": round4(face.sharpness),
                    "small": face.small,
                    "vec": encode_vector(&vector),
                })
            })
            .collect();
        json!({"model": self.model, "items": items})
    }

    /// Parses a received field; anything malformed is a validation error (the field is then ignored).
    pub fn from_field(value: &Value) -> Result<Self, DomainError> {
        let invalid = |what: &str| DomainError::validation_failed(format!("Invalid faces field: {what}"), None);
        let object = value.as_object().ok_or_else(|| invalid("not an object"))?;
        let model = object
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty() && model.len() <= 64)
            .ok_or_else(|| invalid("model"))?
            .to_owned();
        let items = object
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("items"))?;
        if items.len() > MAX_FACES_PER_ASSET {
            return Err(invalid("too many faces"));
        }
        let number = |item: &Map<String, Value>, key: &str| -> Result<f32, DomainError> {
            item.get(key)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .map(|v| v as f32)
                .ok_or_else(|| invalid(key))
        };
        let fraction = |value: &Value| -> Result<f32, DomainError> {
            value
                .as_f64()
                .filter(|v| v.is_finite() && (-0.5..=1.5).contains(v))
                .map(|v| v as f32)
                .ok_or_else(|| invalid("coordinate"))
        };
        let mut faces = Vec::with_capacity(items.len());
        for item in items {
            let item = item.as_object().ok_or_else(|| invalid("item"))?;
            let bbox_values = item
                .get("box")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("box"))?;
            if bbox_values.len() != 4 {
                return Err(invalid("box"));
            }
            let mut bbox = [0f32; 4];
            for (slot, value) in bbox.iter_mut().zip(bbox_values) {
                *slot = fraction(value)?;
            }
            let points = item.get("lm").and_then(Value::as_array).ok_or_else(|| invalid("lm"))?;
            if points.len() != 5 {
                return Err(invalid("lm"));
            }
            let mut landmarks = [[0f32; 2]; 5];
            for (slot, point) in landmarks.iter_mut().zip(points) {
                let pair = point
                    .as_array()
                    .filter(|pair| pair.len() == 2)
                    .ok_or_else(|| invalid("lm"))?;
                *slot = [fraction(&pair[0])?, fraction(&pair[1])?];
            }
            let vec_text = item.get("vec").and_then(Value::as_str).ok_or_else(|| invalid("vec"))?;
            let vector: Vec<f32> = decode_vector(vec_text, FACE_DIMS as i64)?
                .into_iter()
                .map(|v| v as f32)
                .collect();
            faces.push(DetectedFace {
                bbox,
                landmarks,
                score: number(item, "score")?,
                sharpness: number(item, "sharp")?,
                small: item.get("small").and_then(Value::as_bool).unwrap_or(false),
                vector: normalize(&vector),
            });
        }
        Ok(Self { model, items: faces })
    }
}

/// `values / ‖values‖` (zeros stay zeros).
pub fn normalize(values: &[f32]) -> Vec<f32> {
    let norm = values.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm == 0.0 || !norm.is_finite() {
        return vec![0.0; values.len()];
    }
    values.iter().map(|v| v / norm).collect()
}

/// `asset_id:idx`, the key of one face.
pub fn face_key(asset_id: &str, idx: u32) -> String {
    format!("{asset_id}:{idx}")
}

/// Inverse of [`face_key`].
pub fn split_face_key(key: &str) -> Option<(&str, u32)> {
    let (asset_id, idx) = key.rsplit_once(':')?;
    let idx = idx.parse().ok()?;
    is_entity_id(asset_id).then_some((asset_id, idx))
}

/// A person's name as stored: trimmed, inner whitespace collapsed, at most `MAX_NAME_CHARS` characters; empty is
/// "no name".
pub fn clean_name(name: &str) -> Option<String> {
    let cleaned = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = cleaned.chars().take(MAX_NAME_CHARS).collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// A face that takes part in grouping.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupingFace {
    pub asset_id: String,
    pub idx: u32,
    /// Orders the faces (the photo's capture time as stored, or any string that sorts by time).
    pub sort_key: String,
    pub vector: Vec<f32>,
}

/// A person row as grouping needs it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PersonRef {
    pub id: String,
    pub merged_into: Option<String>,
    pub deleted: bool,
}

/// A live correction.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceLabel {
    pub asset_id: String,
    pub idx: u32,
    pub person_id: String,
    pub verdict: Verdict,
}

/// One group of faces: a named person (`person_id`) or an unnamed group (`grp_…`).
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: String,
    pub person_id: Option<String>,
    /// Face keys in grouping order.
    pub faces: Vec<(String, u32)>,
}

/// Follows `merged_into` to the live person `id` ends at; `None` when it ends at a deleted or unknown person or loops.
pub fn resolve_person(people: &HashMap<String, PersonRef>, id: &str) -> Option<String> {
    let mut current = id;
    let mut seen = HashSet::new();
    loop {
        if !seen.insert(current) {
            return None;
        }
        let person = people.get(current)?;
        if person.deleted {
            return None;
        }
        match person.merged_into.as_deref() {
            Some(next) if !next.is_empty() => current = next,
            _ => return Some(current.to_owned()),
        }
    }
}

/// The id of an unnamed group whose first face is `asset_id:idx`.
pub fn unnamed_group_id(asset_id: &str, idx: u32) -> String {
    let digest = Sha256::digest(face_key(asset_id, idx).as_bytes());
    format!("{UNNAMED_GROUP_PREFIX}{}", &hex::encode(digest)[..16])
}

struct Acc {
    person: Option<String>,
    sum: Vec<f32>,
    faces: Vec<usize>,
    /// People some face of this group is labelled `is_not`.
    rejects: BTreeSet<String>,
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn add(sum: &mut [f32], vector: &[f32]) {
    for (s, v) in sum.iter_mut().zip(vector) {
        *s += v;
    }
}

/// Groups `faces` (`docs/design/people.md` §Grouping): labelled faces seed their (resolved) person, every other face
/// joins the group with the closest average similarity within `JOIN_DISTANCE` (never a person it is labelled
/// `is_not` for), then groups merge closest pair first within `MERGE_DISTANCE` (never two people). Deterministic for
/// the same inputs, whatever their order.
pub fn group_faces(faces: &[GroupingFace], people: &[PersonRef], labels: &[FaceLabel]) -> Vec<Group> {
    let people: HashMap<String, PersonRef> = people.iter().map(|p| (p.id.clone(), p.clone())).collect();
    let mut order: Vec<usize> = (0..faces.len())
        .filter(|&i| faces[i].vector.len() == FACE_DIMS)
        .collect();
    order.sort_by(|&a, &b| {
        let (fa, fb) = (&faces[a], &faces[b]);
        (fa.sort_key.as_str(), fa.asset_id.as_str(), fa.idx).cmp(&(fb.sort_key.as_str(), fb.asset_id.as_str(), fb.idx))
    });
    order.dedup_by(|a, b| faces[*a].asset_id == faces[*b].asset_id && faces[*a].idx == faces[*b].idx);

    // Corrections by face, resolved through merges. Several `is` labels: the smallest person id wins.
    let mut is_label: HashMap<(&str, u32), String> = HashMap::new();
    let mut is_not: HashMap<(&str, u32), BTreeSet<String>> = HashMap::new();
    for label in labels {
        let Some(person) = resolve_person(&people, &label.person_id) else {
            continue;
        };
        let key = (label.asset_id.as_str(), label.idx);
        match label.verdict {
            Verdict::Is => {
                let entry = is_label.entry(key).or_insert_with(|| person.clone());
                if person < *entry {
                    *entry = person;
                }
            }
            Verdict::IsNot => {
                is_not.entry(key).or_default().insert(person);
            }
        }
    }

    let mut groups: Vec<Acc> = Vec::new();
    let mut by_person: HashMap<String, usize> = HashMap::new();
    let mut pending = Vec::new();
    for &i in &order {
        let face = &faces[i];
        let key = (face.asset_id.as_str(), face.idx);
        let rejects = is_not.get(&key).cloned().unwrap_or_default();
        match is_label.get(&key) {
            Some(person) if !rejects.contains(person) => {
                let g = *by_person.entry(person.clone()).or_insert_with(|| {
                    groups.push(Acc {
                        person: Some(person.clone()),
                        sum: vec![0.0; FACE_DIMS],
                        faces: Vec::new(),
                        rejects: BTreeSet::new(),
                    });
                    groups.len() - 1
                });
                add(&mut groups[g].sum, &face.vector);
                groups[g].faces.push(i);
                groups[g].rejects.extend(rejects);
            }
            _ => pending.push((i, rejects)),
        }
    }

    for (i, rejects) in pending {
        let face = &faces[i];
        let mut best: Option<(usize, f32)> = None;
        for (g, group) in groups.iter().enumerate() {
            if group.person.as_ref().is_some_and(|p| rejects.contains(p)) {
                continue;
            }
            let similarity = dot(&group.sum, &face.vector) / group.faces.len() as f32;
            if best.is_none_or(|(_, s)| similarity > s) {
                best = Some((g, similarity));
            }
        }
        match best {
            Some((g, similarity)) if 1.0 - similarity <= JOIN_DISTANCE => {
                add(&mut groups[g].sum, &face.vector);
                groups[g].faces.push(i);
                groups[g].rejects.extend(rejects);
            }
            _ => groups.push(Acc {
                person: None,
                sum: face.vector.clone(),
                faces: vec![i],
                rejects,
            }),
        }
    }

    merge_pass(&mut groups);

    let rank: HashMap<usize, usize> = order.iter().enumerate().map(|(r, &i)| (i, r)).collect();
    groups
        .into_iter()
        .filter(|group| !group.faces.is_empty())
        .map(|group| {
            let mut members: Vec<usize> = group.faces;
            members.sort_by_key(|i| rank.get(i).copied().unwrap_or(usize::MAX));
            let first = &faces[members[0]];
            Group {
                id: group
                    .person
                    .clone()
                    .unwrap_or_else(|| unnamed_group_id(&first.asset_id, first.idx)),
                person_id: group.person,
                faces: members
                    .iter()
                    .map(|&i| (faces[i].asset_id.clone(), faces[i].idx))
                    .collect(),
            }
        })
        .collect()
}

fn can_merge(a: &Acc, b: &Acc) -> bool {
    match (&a.person, &b.person) {
        (Some(_), Some(_)) => false,
        (Some(p), None) => !b.rejects.contains(p),
        (None, Some(p)) => !a.rejects.contains(p),
        (None, None) => true,
    }
}

fn linkage(a: &Acc, b: &Acc) -> f32 {
    dot(&a.sum, &b.sum) / (a.faces.len() * b.faces.len()) as f32
}

/// Closest pair first; a pair is checked again with the current sums before it merges.
fn merge_pass(groups: &mut [Acc]) {
    let mut candidates: Vec<(f32, usize, usize)> = Vec::new();
    for a in 0..groups.len() {
        for b in a + 1..groups.len() {
            if !can_merge(&groups[a], &groups[b]) {
                continue;
            }
            let similarity = linkage(&groups[a], &groups[b]);
            if 1.0 - similarity <= MERGE_DISTANCE {
                candidates.push((similarity, a, b));
            }
        }
    }
    candidates.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    let mut parent: Vec<usize> = (0..groups.len()).collect();
    let find = |parent: &mut Vec<usize>, mut i: usize| {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    };
    for (_, a, b) in candidates {
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra == rb || !can_merge(&groups[ra], &groups[rb]) {
            continue;
        }
        if 1.0 - linkage(&groups[ra], &groups[rb]) > MERGE_DISTANCE {
            continue;
        }
        // The named group (or the lower index) absorbs the other.
        let (keep, gone) = if groups[rb].person.is_some() {
            (rb, ra)
        } else {
            (ra, rb)
        };
        let moved = std::mem::take(&mut groups[gone].faces);
        let rejects = std::mem::take(&mut groups[gone].rejects);
        let sum = std::mem::take(&mut groups[gone].sum);
        add(&mut groups[keep].sum, &sum);
        groups[keep].faces.extend(moved);
        groups[keep].rejects.extend(rejects);
        parent[gone] = keep;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit vector close to axis `axis`, tilted by `tilt` toward axis `axis + 1`.
    fn vector(axis: usize, tilt: f32) -> Vec<f32> {
        let mut v = vec![0.0; FACE_DIMS];
        v[axis] = 1.0;
        v[(axis + 1) % FACE_DIMS] = tilt;
        normalize(&v)
    }

    fn face(asset: &str, idx: u32, when: &str, v: Vec<f32>) -> GroupingFace {
        GroupingFace {
            asset_id: asset.into(),
            idx,
            sort_key: when.into(),
            vector: v,
        }
    }

    fn person(id: &str) -> PersonRef {
        PersonRef {
            id: id.into(),
            ..PersonRef::default()
        }
    }

    fn label(asset: &str, idx: u32, person: &str, verdict: Verdict) -> FaceLabel {
        FaceLabel {
            asset_id: asset.into(),
            idx,
            person_id: person.into(),
            verdict,
        }
    }

    fn members(groups: &[Group], id: &str) -> Vec<String> {
        groups
            .iter()
            .find(|g| g.id == id)
            .map(|g| g.faces.iter().map(|(a, i)| face_key(a, *i)).collect())
            .unwrap_or_default()
    }

    fn sample() -> Vec<GroupingFace> {
        vec![
            face("asset_a", 0, "2024-01-01", vector(0, 0.0)),
            face("asset_b", 0, "2024-01-02", vector(0, 0.2)),
            face("asset_c", 0, "2024-01-03", vector(5, 0.0)),
            face("asset_d", 0, "2024-01-04", vector(0, 0.05)),
            face("asset_e", 1, "2024-01-05", vector(5, 0.1)),
        ]
    }

    #[test]
    fn groups_similar_faces_and_names_unnamed_groups_by_their_first_face() {
        let groups = group_faces(&sample(), &[], &[]);
        assert_eq!(groups.len(), 2);
        let first = unnamed_group_id("asset_a", 0);
        assert_eq!(members(&groups, &first), ["asset_a:0", "asset_b:0", "asset_d:0"]);
        assert_eq!(
            members(&groups, &unnamed_group_id("asset_c", 0)),
            ["asset_c:0", "asset_e:1"]
        );
        assert!(groups.iter().all(|g| g.person_id.is_none()));
    }

    #[test]
    fn the_result_does_not_depend_on_input_order() {
        let mut reversed = sample();
        reversed.reverse();
        assert_eq!(group_faces(&sample(), &[], &[]), group_faces(&reversed, &[], &[]));
    }

    #[test]
    fn labels_seed_people_and_others_follow() {
        let people = [person("per_ana")];
        let labels = [label("asset_d", 0, "per_ana", Verdict::Is)];
        let groups = group_faces(&sample(), &people, &labels);
        assert_eq!(members(&groups, "per_ana"), ["asset_a:0", "asset_b:0", "asset_d:0"]);
        assert_eq!(
            groups.iter().find(|g| g.id == "per_ana").unwrap().person_id.as_deref(),
            Some("per_ana")
        );
    }

    #[test]
    fn a_face_never_joins_a_person_it_is_not() {
        let people = [person("per_ana")];
        let labels = [
            label("asset_a", 0, "per_ana", Verdict::Is),
            label("asset_b", 0, "per_ana", Verdict::IsNot),
        ];
        let groups = group_faces(&sample(), &people, &labels);
        assert_eq!(members(&groups, "per_ana"), ["asset_a:0", "asset_d:0"]);
        assert!(
            groups
                .iter()
                .any(|g| g.person_id.is_none() && members(&groups, &g.id) == ["asset_b:0"])
        );
    }

    #[test]
    fn merged_people_resolve_and_two_people_never_merge() {
        let mut luis = person("per_luis");
        luis.merged_into = Some("per_ana".into());
        let people = [person("per_ana"), luis, person("per_eva")];
        let labels = [
            label("asset_a", 0, "per_luis", Verdict::Is),
            label("asset_b", 0, "per_eva", Verdict::Is),
        ];
        let groups = group_faces(&sample(), &people, &labels);
        assert_eq!(members(&groups, "per_ana"), ["asset_a:0", "asset_d:0"]);
        assert_eq!(members(&groups, "per_eva"), ["asset_b:0"]);
    }

    #[test]
    fn labels_of_deleted_people_are_ignored() {
        let mut gone = person("per_gone");
        gone.deleted = true;
        let groups = group_faces(&sample(), &[gone], &[label("asset_c", 0, "per_gone", Verdict::Is)]);
        assert!(groups.iter().all(|g| g.person_id.is_none()));
    }

    #[test]
    fn resolve_person_stops_on_loops() {
        let mut a = person("per_a");
        a.merged_into = Some("per_b".into());
        let mut b = person("per_b");
        b.merged_into = Some("per_a".into());
        let people: HashMap<String, PersonRef> = [a, b].into_iter().map(|p| (p.id.clone(), p)).collect();
        assert_eq!(resolve_person(&people, "per_a"), None);
        assert_eq!(resolve_person(&people, "per_missing"), None);
    }

    #[test]
    fn faces_field_round_trips_and_rejects_bad_values() {
        let record = FacesRecord {
            model: FACES_MODEL.into(),
            items: vec![DetectedFace {
                bbox: [0.1, 0.2, 0.3, 0.4],
                landmarks: [[0.15, 0.3], [0.3, 0.3], [0.22, 0.4], [0.17, 0.5], [0.28, 0.5]],
                score: 0.93,
                sharpness: 0.5,
                small: false,
                vector: vector(3, 0.5),
            }],
        };
        let parsed = FacesRecord::from_field(&record.to_field()).unwrap();
        assert_eq!(parsed.model, FACES_MODEL);
        assert_eq!(parsed.items[0].bbox, [0.1, 0.2, 0.3, 0.4]);
        assert!((dot(&parsed.items[0].vector, &record.items[0].vector) - 1.0).abs() < 1e-5);

        let mut bad = record.to_field();
        bad["items"][0]["vec"] = Value::from("AAAA");
        assert!(FacesRecord::from_field(&bad).is_err());
        let mut bad = record.to_field();
        bad["items"][0]["box"] = json!([0.1, 0.2, 9.0, 0.4]);
        assert!(FacesRecord::from_field(&bad).is_err());
        assert!(FacesRecord::from_field(&json!({"model": "", "items": []})).is_err());
        assert!(
            FacesRecord::from_field(&json!({"model": "m", "items": []}))
                .unwrap()
                .items
                .is_empty()
        );
    }

    #[test]
    fn names_and_keys() {
        assert_eq!(clean_name("  Ana   María \n"), Some("Ana María".into()));
        assert_eq!(clean_name("   "), None);
        assert_eq!(clean_name(&"x".repeat(500)).unwrap().chars().count(), MAX_NAME_CHARS);
        assert_eq!(split_face_key("asset_1:3"), Some(("asset_1", 3)));
        assert_eq!(split_face_key("bad"), None);
        assert!(is_small_face(40.0, 0.99));
        assert!(is_small_face(100.0, 0.5));
        assert!(!is_small_face(100.0, 0.9));
    }
}
