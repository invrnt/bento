use super::*;
use crate::people::{Group, group_faces};

/// A unit vector at `distance` from axis `axis`, turned toward axis `toward`.
fn vector(axis: usize, toward: usize, distance: f32) -> Vec<f32> {
    let cosine = 1.0 - distance;
    let mut v = vec![0.0; PET_DIMS];
    v[axis] = cosine;
    v[toward] += (1.0 - cosine * cosine).sqrt();
    v
}

fn pet(asset: &str, n: u32, when: &str, v: Vec<f32>) -> GroupingFace {
    GroupingFace {
        asset_id: asset.into(),
        idx: PET_INDEX_BASE + n,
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

fn label(asset: &str, n: u32, person: &str, verdict: Verdict) -> FaceLabel {
    FaceLabel {
        asset_id: asset.into(),
        idx: PET_INDEX_BASE + n,
        person_id: person.into(),
        verdict,
    }
}

fn group(pets: &[GroupingFace], people: &[PersonRef], labels: &[FaceLabel]) -> Vec<Group> {
    group_faces(pets, people, labels, &HashMap::new())
}

fn assignment(groups: &[Group]) -> HashMap<String, String> {
    groups
        .iter()
        .flat_map(|g| g.faces.iter().map(|(a, i)| (face_key(a, *i), g.id.clone())))
        .collect()
}

fn photos_of(groups: &[Group], id: &str) -> Vec<String> {
    groups
        .iter()
        .find(|group| group.id == id)
        .map(|group| group.faces.iter().map(|(asset, _)| asset.clone()).collect())
        .unwrap_or_default()
}

fn named(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

#[test]
fn pets_group_more_strictly_than_faces() {
    let pets = [
        pet("a", 0, "1", vector(0, 1, 0.0)),
        pet("b", 0, "2", vector(0, 1, 0.3)),
        pet("c", 0, "3", vector(0, 2, 0.44)),
    ];
    let groups = group(&pets, &[], &[]);
    assert_eq!(groups.len(), 2, "0.44 is a face's distance, not a pet's");
    assert_eq!(groups[0].faces.len(), 2);
}

#[test]
fn faces_and_pets_never_share_a_group() {
    let mut face = pet("a", 0, "1", vec![0.0; crate::people::FACE_DIMS]);
    face.idx = 0;
    face.vector[0] = 1.0;
    let groups = group(&[face, pet("a", 0, "1", vector(0, 1, 0.0))], &[], &[]);
    assert_eq!(groups.len(), 2);
}

#[test]
fn two_pets_of_one_photo_are_two_animals() {
    let pets = [
        pet("a", 0, "1", vector(0, 1, 0.0)),
        pet("a", 1, "1", vector(0, 1, 0.05)),
        pet("b", 0, "2", vector(0, 1, 0.0)),
    ];
    let groups = group(&pets, &[], &[]);
    assert_eq!(groups.len(), 2);
    for group in &groups {
        let photos: HashSet<&String> = group.faces.iter().map(|(asset, _)| asset).collect();
        assert_eq!(photos.len(), group.faces.len());
    }
}

#[test]
fn a_pet_between_two_named_look_alikes_is_left_to_ask() {
    // Luna and Toby are at 0.1 of each other, on both sides of the new photo.
    let pets = [
        pet("luna", 0, "1", vector(0, 1, 0.0)),
        pet("toby", 0, "2", vector(0, 1, 0.1)),
        pet("new", 0, "3", vector(0, 2, 0.02)),
        pet("clear", 0, "4", vector(0, 1, 0.0)),
    ];
    let people = [person("person_luna"), person("person_toby")];
    let labels = [
        label("luna", 0, "person_luna", Verdict::Is),
        label("toby", 0, "person_toby", Verdict::Is),
    ];
    let groups = group(&pets, &people, &labels);
    assert_eq!(photos_of(&groups, "person_luna"), ["luna", "clear"]);
    let asked = assignment(&groups)[&face_key("new", PET_INDEX_BASE)].clone();
    // 0.02 against 0.118: Luna wins by more than the margin.
    assert_eq!(asked, "person_luna");

    let mut between = vec![0.0; PET_DIMS];
    for (slot, (a, b)) in between.iter_mut().zip(pets[0].vector.iter().zip(&pets[1].vector)) {
        *slot = a + b;
    }
    let pets = [
        pets[0].clone(),
        pets[1].clone(),
        pet("new", 0, "3", normalize(&between)),
    ];
    let groups = group(&pets, &people, &labels);
    let unnamed = assignment(&groups)[&face_key("new", PET_INDEX_BASE)].clone();
    assert!(unnamed.starts_with(UNNAMED_GROUP_PREFIX), "{unnamed}");
    let questions = suggest_pets(
        &pets,
        &people,
        &labels,
        &assignment(&groups),
        &named(&["person_luna", "person_toby"]),
    );
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].group_id, unnamed);
    assert_eq!(questions[0].candidates.len(), 2);
}

#[test]
fn close_groups_are_asked_about_until_they_are_answered() {
    let pets = [
        pet("a", 0, "1", vector(0, 1, 0.0)),
        pet("b", 0, "2", vector(0, 2, 0.5)),
        pet("c", 0, "3", vector(0, 3, 0.7)),
    ];
    let people = [person("person_luna")];
    let mut labels = vec![label("a", 0, "person_luna", Verdict::Is)];
    let groups = assignment(&group(&pets, &people, &labels));
    let luna = named(&["person_luna"]);
    let questions = suggest_pets(&pets, &people, &labels, &groups, &luna);
    assert_eq!(questions.len(), 1, "0.7 is another animal");
    assert_eq!(questions[0].faces, [("b".to_string(), PET_INDEX_BASE)]);
    assert_eq!(questions[0].candidates, ["person_luna"]);
    assert!(suggest_pets(&pets, &people, &labels, &groups, &named(&[])).is_empty());

    labels.push(label("b", 0, "person_luna", Verdict::IsNot));
    assert!(suggest_pets(&pets, &people, &labels, &groups, &luna).is_empty());
}

#[test]
fn an_animal_next_to_luna_is_not_asked_to_be_luna() {
    let pets = [
        pet("a", 0, "1", vector(0, 1, 0.0)),
        pet("a", 1, "1", vector(0, 2, 0.45)),
    ];
    let people = [person("person_luna")];
    let labels = [label("a", 0, "person_luna", Verdict::Is)];
    let groups = assignment(&group(&pets, &people, &labels));
    assert!(suggest_pets(&pets, &people, &labels, &groups, &named(&["person_luna"])).is_empty());
}

#[test]
fn pets_field_round_trips_and_rejects_bad_values() {
    let record = PetsRecord {
        model: PETS_MODEL.into(),
        items: vec![DetectedPet {
            bbox: [0.1, 0.2, 0.3, 0.4],
            kind: PetKind::Dog,
            score: 0.93,
            vector: vector(3, 4, 0.2),
        }],
    };
    let field = record.to_field();
    assert_eq!(field["items"][0]["kind"], "dog");
    let parsed = PetsRecord::from_field(&field).unwrap();
    assert_eq!(
        (parsed.items[0].bbox, parsed.items[0].kind),
        ([0.1, 0.2, 0.3, 0.4], PetKind::Dog)
    );
    assert!((dot(&parsed.items[0].vector, &record.items[0].vector) - 1.0).abs() < 1e-5);
    for (key, value) in [
        ("vec", json!("AAAA")),
        ("box", json!([0.1, 0.2, 9.0, 0.4])),
        ("box", json!([0.1])),
        ("kind", json!("horse")),
        ("score", json!(null)),
    ] {
        let mut bad = field.clone();
        bad["items"][0][key] = value;
        assert!(PetsRecord::from_field(&bad).is_err(), "{key}");
    }
    assert!(
        PetsRecord::from_field(&PetsRecord::empty().to_field())
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn labels_travel_in_their_own_field() {
    let mut face = label("a", 0, "person_ana", Verdict::Is);
    face.idx = 2;
    let labels = [face.clone(), label("a", 1, "person_luna", Verdict::IsNot)];
    let field = pet_labels_to_field(&labels);
    assert_eq!(
        field,
        json!([{"face": 1, "person": "person_luna", "verdict": "is_not"}])
    );
    assert_eq!(pet_labels_from_field("a", &field), [labels[1].clone()]);
    assert_eq!(
        crate::people::labels_to_field(&labels),
        json!([{"face": 2, "person": "person_ana", "verdict": "is"}])
    );
    let far = json!([{"face": MAX_PETS_PER_ASSET, "person": "p", "verdict": "is"}]);
    assert!(pet_labels_from_field("a", &far).is_empty());
}
