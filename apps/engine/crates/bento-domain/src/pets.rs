//! Pets (`docs/design/pets.md`): the cats and dogs found in a photo, the synced `asset_index.pets` and
//! `asset_index.pet_labels` fields, and the questions asked about groups that may be a named pet.
//!
//! Everywhere else a pet is a face whose index starts at [`PET_INDEX_BASE`]: the same groups, labels and people.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Value, json};

use crate::errors::DomainError;
use crate::people::{
    FaceLabel, GroupingFace, PersonRef, UNNAMED_GROUP_PREFIX, Verdict, dot, face_key, label_items, labels_from_items,
    normalize, resolve_person, round4,
};
use crate::sync_codec::{decode_vector, encode_vector};

/// The detector and identifier pair that produced a pet.
pub const PETS_MODEL: &str = "rfdetr-nano+avito-dinov2s";
/// Size of the identifier's vector.
pub const PET_DIMS: usize = 384;
/// At most this many pets of one photo are kept: the largest ones.
pub const MAX_PETS_PER_ASSET: usize = 16;
/// Animals the detector is less sure of are left out.
pub const MIN_PET_SCORE: f32 = 0.6;
/// Animals whose shorter side is under this many pixels of the analyzed image are left out.
pub const MIN_PET_PX: f32 = 64.0;
/// Index of a photo's first pet; faces stay far under it (`MAX_FACES_PER_ASSET`).
pub const PET_INDEX_BASE: u32 = 1000;
/// An unnamed pet is listed once it is in this many photos…
pub const MIN_LISTED_PET_PHOTOS: i64 = 4;
/// …taken on this many different days (a stray dog of one afternoon is not).
pub const MIN_LISTED_PET_DAYS: i64 = 3;
/// A group is asked about when its average distance to a named pet is at most this.
pub const ASK_DISTANCE: f32 = 0.55;
/// The second closest named pet is offered too when it is this much farther at most.
pub const ASK_BOTH_MARGIN: f32 = 0.05;
/// Most questions given at once.
pub const MAX_SUGGESTIONS: usize = 30;

crate::str_enum! {
    /// The animals the detector knows.
    pub enum PetKind {
        Cat = "cat",
        Dog = "dog",
    }
}

crate::str_enum! {
    /// Who a group is.
    pub enum SubjectKind {
        Person = "person",
        Cat = "cat",
        Dog = "dog",
    }
}

impl SubjectKind {
    pub fn is_pet(self) -> bool {
        self != Self::Person
    }
}

impl From<PetKind> for SubjectKind {
    fn from(kind: PetKind) -> Self {
        match kind {
            PetKind::Cat => Self::Cat,
            PetKind::Dog => Self::Dog,
        }
    }
}

/// Whether index `idx` of a photo is a pet (else a face).
pub fn is_pet_index(idx: u32) -> bool {
    idx >= PET_INDEX_BASE
}

/// One cat or dog found in a photo. `bbox` is `[x, y, w, h]`, fractions of the analyzed image.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedPet {
    pub bbox: [f32; 4],
    pub kind: PetKind,
    pub score: f32,
    /// Unit-length vector of `PET_DIMS` values.
    pub vector: Vec<f32>,
}

/// The pets of one photo as one analysis left them: the `asset_index.pets` field.
#[derive(Debug, Clone, PartialEq)]
pub struct PetsRecord {
    pub model: String,
    pub items: Vec<DetectedPet>,
}

impl PetsRecord {
    /// A photo without pets.
    pub fn empty() -> Self {
        Self {
            model: PETS_MODEL.to_owned(),
            items: Vec::new(),
        }
    }

    /// The wire value: `{"model", "items": [{"box", "kind", "score", "vec"}]}`.
    pub fn to_field(&self) -> Value {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|pet| {
                let vector: Vec<f64> = pet.vector.iter().map(|v| f64::from(*v)).collect();
                json!({
                    "box": pet.bbox.map(round4),
                    "kind": pet.kind.as_str(),
                    "score": round4(pet.score),
                    "vec": encode_vector(&vector),
                })
            })
            .collect();
        json!({"model": self.model, "items": items})
    }

    /// Parses a received field; anything malformed is a validation error (the field is then ignored).
    pub fn from_field(value: &Value) -> Result<Self, DomainError> {
        let invalid = |what: &str| DomainError::validation_failed(format!("Invalid pets field: {what}"), None);
        let model = value
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty() && model.len() <= 64)
            .ok_or_else(|| invalid("model"))?
            .to_owned();
        let items = value
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("items"))?;
        if items.len() > MAX_PETS_PER_ASSET {
            return Err(invalid("too many pets"));
        }
        let mut pets = Vec::with_capacity(items.len());
        for item in items {
            let sides = item
                .get("box")
                .and_then(Value::as_array)
                .filter(|sides| sides.len() == 4)
                .ok_or_else(|| invalid("box"))?;
            let mut bbox = [0f32; 4];
            for (slot, side) in bbox.iter_mut().zip(sides) {
                *slot = side
                    .as_f64()
                    .filter(|v| v.is_finite() && (-0.5..=1.5).contains(v))
                    .ok_or_else(|| invalid("box"))? as f32;
            }
            let kind: PetKind = item
                .get("kind")
                .and_then(Value::as_str)
                .and_then(|kind| kind.parse().ok())
                .ok_or_else(|| invalid("kind"))?;
            let score = item
                .get("score")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .ok_or_else(|| invalid("score"))? as f32;
            let text = item.get("vec").and_then(Value::as_str).ok_or_else(|| invalid("vec"))?;
            let vector: Vec<f32> = decode_vector(text, PET_DIMS as i64)?
                .into_iter()
                .map(|v| v as f32)
                .collect();
            pets.push(DetectedPet {
                bbox,
                kind,
                score,
                vector: normalize(&vector),
            });
        }
        Ok(Self { model, items: pets })
    }
}

/// The corrections of one photo's pets: the `asset_index.pet_labels` field (`face` is the position in `pets`).
pub fn pet_labels_to_field(labels: &[FaceLabel]) -> Value {
    label_items(
        labels
            .iter()
            .filter(|label| is_pet_index(label.idx))
            .map(|label| (label.idx - PET_INDEX_BASE, label)),
    )
}

/// Inverse of [`pet_labels_to_field`] for `asset_id`; malformed items are left out (`null` is no labels).
pub fn pet_labels_from_field(asset_id: &str, value: &Value) -> Vec<FaceLabel> {
    labels_from_items(asset_id, value, MAX_PETS_PER_ASSET, PET_INDEX_BASE)
}

/// A question: may the faces of `group_id` be one of `candidates`?
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub group_id: String,
    pub faces: Vec<(String, u32)>,
    /// One or two named pets, the closest first.
    pub candidates: Vec<String>,
}

#[derive(Default)]
struct Members {
    sum: Vec<f32>,
    faces: Vec<(String, u32)>,
    photos: HashSet<String>,
    rejects: BTreeSet<String>,
}

/// The unnamed groups of `pets` close enough to one of `named` (live person ids) to ask about, most photos first.
/// `assigned` is the current grouping (face key → group id). A pet that some face of the group is not, or that is in
/// the same photos as the group, is never offered.
pub fn suggest_pets(
    pets: &[GroupingFace],
    people: &[PersonRef],
    labels: &[FaceLabel],
    assigned: &HashMap<String, String>,
    named: &BTreeSet<String>,
) -> Vec<Suggestion> {
    let people: HashMap<String, PersonRef> = people.iter().map(|p| (p.id.clone(), p.clone())).collect();
    let mut rejects: HashMap<(&str, u32), BTreeSet<String>> = HashMap::new();
    for label in labels.iter().filter(|label| label.verdict == Verdict::IsNot) {
        if let Some(person) = resolve_person(&people, &label.person_id) {
            rejects
                .entry((label.asset_id.as_str(), label.idx))
                .or_default()
                .insert(person);
        }
    }
    let mut groups: BTreeMap<&str, Members> = BTreeMap::new();
    for pet in pets
        .iter()
        .filter(|pet| is_pet_index(pet.idx) && pet.vector.len() == PET_DIMS)
    {
        let Some(group) = assigned.get(&face_key(&pet.asset_id, pet.idx)) else {
            continue;
        };
        let members = groups.entry(group.as_str()).or_default();
        members.sum.resize(PET_DIMS, 0.0);
        for (sum, value) in members.sum.iter_mut().zip(&pet.vector) {
            *sum += value;
        }
        members.faces.push((pet.asset_id.clone(), pet.idx));
        members.photos.insert(pet.asset_id.clone());
        if let Some(rejected) = rejects.get(&(pet.asset_id.as_str(), pet.idx)) {
            members.rejects.extend(rejected.iter().cloned());
        }
    }
    let mut found: Vec<(f32, Suggestion)> = Vec::new();
    for (id, group) in groups.iter().filter(|(id, _)| id.starts_with(UNNAMED_GROUP_PREFIX)) {
        let mut close: Vec<(f32, &str)> = groups
            .iter()
            .filter(|(person, _)| named.contains(**person) && !group.rejects.contains(**person))
            .filter(|(_, pet)| !together(&group.photos, &pet.photos))
            .map(|(person, pet)| {
                let pairs = (group.faces.len() * pet.faces.len()) as f32;
                (1.0 - dot(&group.sum, &pet.sum) / pairs, *person)
            })
            .filter(|(distance, _)| *distance <= ASK_DISTANCE)
            .collect();
        close.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)));
        let Some(&(nearest, _)) = close.first() else {
            continue;
        };
        let mut faces = group.faces.clone();
        faces.sort();
        found.push((
            nearest,
            Suggestion {
                group_id: (*id).to_owned(),
                faces,
                candidates: close
                    .iter()
                    .take(2)
                    .filter(|(distance, _)| distance - nearest <= ASK_BOTH_MARGIN)
                    .map(|(_, person)| (*person).to_owned())
                    .collect(),
            },
        ));
    }
    found.sort_by(|a, b| {
        b.1.faces
            .len()
            .cmp(&a.1.faces.len())
            .then(a.0.total_cmp(&b.0))
            .then(a.1.group_id.cmp(&b.1.group_id))
    });
    found
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(_, suggestion)| suggestion)
        .collect()
}

/// Whether two groups share too many photos to be one animal: any at all in small groups, over 2 % in large ones (a
/// mirror, a photo of a photo, one animal found twice).
pub(crate) fn together(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    let (small, large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    small.iter().filter(|photo| large.contains(*photo)).count() * 50 > small.len()
}

#[cfg(test)]
#[path = "pets_tests.rs"]
mod tests;
