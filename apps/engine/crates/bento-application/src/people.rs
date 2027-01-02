//! People and pets found in photos (`docs/design/people.md`, `docs/design/pets.md`): background analysis, grouping,
//! and the corrections people make (name, merge, "not this person", hide, "yes, that is Luna"), which travel to their
//! other devices.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_domain::people::{
    FaceLabel, FacesRecord, MIN_LISTED_GROUP_FACES, MIN_LISTED_PET_DAYS, MIN_LISTED_PET_PHOTOS, PetsRecord,
    SubjectKind, Verdict, clean_name, group_faces, is_pet_index, suggest_pets, unnamed_group_id,
};
use bento_domain::storage::BlobKind;
use bento_ports::people::{
    AssetFace, CoverFace, FaceAnalyzerPort, GroupSummary, PeopleCounts, PeopleStorePort, PersonRow, PetAnalyzerPort,
};
use bento_ports::repositories::ClockPort;
use tokio::sync::Mutex;

use crate::media::service::{BlobRefCatalogPort, BlobSourceMaterializerPort, MaterializedPath};
use crate::sync::ports::AssetIndexRecorderPort;

const LOGGER: &str = "bento.people";
/// Photos analyzed by one `faces` job.
pub const FACES_BATCH: i64 = 16;
/// Crops shown with a question.
const SUGGESTION_SAMPLES: i64 = 4;
/// Faces one question, and its answer, names at most.
pub const MAX_SUGGESTION_FACES: usize = 500;

/// Analysis progress, as the People screen and Settings show it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PeopleStatus {
    pub enabled: bool,
    /// The face addon is installed on this device (desktop only).
    pub analyzer_available: bool,
    /// The pets addon is installed on this device (desktop only).
    pub pets_available: bool,
    pub counts: PeopleCounts,
}

/// What one analysis batch did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BatchOutcome {
    pub analyzed: i64,
    /// More photos wait (the job queues the next batch).
    pub more: bool,
}

/// "¿Es Luna?": an unnamed group that may be one of `candidates`.
#[derive(Debug, Clone, PartialEq)]
pub struct PeopleSuggestion {
    pub id: String,
    pub kind: SubjectKind,
    pub photo_count: i64,
    pub samples: Vec<CoverFace>,
    pub faces: Vec<(String, u32)>,
    pub candidates: Vec<GroupSummary>,
}

pub struct PeopleService {
    store: Arc<dyn PeopleStorePort>,
    analyzer: Option<Arc<dyn FaceAnalyzerPort>>,
    pet_analyzer: Option<Arc<dyn PetAnalyzerPort>>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    materializer: Arc<dyn BlobSourceMaterializerPort>,
    recorder: Option<Arc<dyn AssetIndexRecorderPort>>,
    clock: Arc<dyn ClockPort>,
    grouping: Mutex<()>,
}

fn not_found(id: &str) -> DomainError {
    DomainError::new(
        "person_not_found",
        "Person not found",
        bento_domain::details! {"id" => id},
    )
}

impl PeopleService {
    pub fn new(
        store: Arc<dyn PeopleStorePort>,
        analyzer: Option<Arc<dyn FaceAnalyzerPort>>,
        pet_analyzer: Option<Arc<dyn PetAnalyzerPort>>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        materializer: Arc<dyn BlobSourceMaterializerPort>,
        recorder: Option<Arc<dyn AssetIndexRecorderPort>>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            store,
            analyzer,
            pet_analyzer,
            blob_refs,
            materializer,
            recorder,
            clock,
            grouping: Mutex::new(()),
        }
    }

    fn analyzer(&self) -> Option<&Arc<dyn FaceAnalyzerPort>> {
        self.analyzer.as_ref().filter(|analyzer| analyzer.is_available())
    }

    fn pet_analyzer(&self) -> Option<&Arc<dyn PetAnalyzerPort>> {
        self.pet_analyzer.as_ref().filter(|analyzer| analyzer.is_available())
    }

    pub async fn status(&self) -> Result<PeopleStatus, DomainError> {
        Ok(PeopleStatus {
            enabled: self.store.enabled().await?,
            analyzer_available: self.analyzer().is_some(),
            pets_available: self.pet_analyzer().is_some(),
            counts: self.store.counts().await?,
        })
    }

    /// Whether a `faces` job has work: on, and some photo waits for an addon that is here.
    pub async fn has_pending(&self) -> Result<bool, DomainError> {
        if !self.store.enabled().await? {
            return Ok(false);
        }
        if self.analyzer().is_some() && !self.store.pending_assets(1).await?.is_empty() {
            return Ok(true);
        }
        Ok(self.pet_analyzer().is_some() && !self.store.pending_pet_assets(1).await?.is_empty())
    }

    /// Looks for faces in up to `limit` photos that wait or, once none does, for pets; stores and publishes what it
    /// finds, then groups again.
    pub async fn analyze_batch(&self, limit: i64) -> Result<BatchOutcome, DomainError> {
        if !self.store.enabled().await? {
            return Ok(BatchOutcome::default());
        }
        let mut analyzed = self.analyze_faces(limit).await?;
        if analyzed == 0 {
            analyzed = self.analyze_pets(limit).await?;
        }
        self.regroup().await?;
        let more = analyzed > 0 && self.has_pending().await?;
        Ok(BatchOutcome { analyzed, more })
    }

    async fn analyze_faces(&self, limit: i64) -> Result<i64, DomainError> {
        let Some(analyzer) = self.analyzer().cloned() else {
            return Ok(0);
        };
        let sources = self.previews(self.store.pending_assets(limit).await?).await?;
        if sources.is_empty() {
            return Ok(0);
        }
        let paths: Vec<&Path> = sources.iter().map(|(_, source)| source.path()).collect();
        let results = analyzer.analyze(&paths).await?;
        let mut analyzed = 0;
        for ((asset_id, _), result) in sources.iter().zip(results) {
            // An unreadable image is stored with no faces, so it is not tried again.
            let record = result.unwrap_or_else(|| FacesRecord {
                model: bento_domain::people::FACES_MODEL.to_string(),
                items: Vec::new(),
            });
            self.store.save_faces(asset_id, &record).await?;
            if let Some(recorder) = &self.recorder
                && let Err(error) = recorder.record_faces(asset_id, Some(&record)).await
            {
                tracing::warn!(target: LOGGER, "Could not publish the faces of a photo: {}", error.code);
            }
            analyzed += 1;
        }
        Ok(analyzed)
    }

    async fn analyze_pets(&self, limit: i64) -> Result<i64, DomainError> {
        let Some(analyzer) = self.pet_analyzer().cloned() else {
            return Ok(0);
        };
        let sources = self.previews(self.store.pending_pet_assets(limit).await?).await?;
        if sources.is_empty() {
            return Ok(0);
        }
        let paths: Vec<&Path> = sources.iter().map(|(_, source)| source.path()).collect();
        let results = analyzer.analyze(&paths).await?;
        let mut analyzed = 0;
        for ((asset_id, _), result) in sources.iter().zip(results) {
            let record = result.unwrap_or_else(PetsRecord::empty);
            self.store.save_pets(asset_id, &record).await?;
            if let Some(recorder) = &self.recorder
                && let Err(error) = recorder.record_pets(asset_id, &record).await
            {
                tracing::warn!(target: LOGGER, "Could not publish the pets of a photo: {}", error.code);
            }
            analyzed += 1;
        }
        Ok(analyzed)
    }

    /// The previews of `ids` that can be read now.
    async fn previews(&self, ids: Vec<String>) -> Result<Vec<(String, MaterializedPath)>, DomainError> {
        let mut sources: Vec<(String, MaterializedPath)> = Vec::with_capacity(ids.len());
        for asset_id in ids {
            let Some(preview) = self.blob_refs.latest_for_asset(&asset_id, BlobKind::Preview).await? else {
                continue;
            };
            match self.materializer.materialize(&preview).await {
                Ok(path) => sources.push((asset_id, path)),
                // Not reachable now (offline, a download that failed): the next batch tries again.
                Err(error) => {
                    tracing::info!(target: LOGGER, "Could not read the preview of a photo to analyze: {}", error.code);
                    if sources.is_empty() {
                        return Err(error);
                    }
                    break;
                }
            }
        }
        Ok(sources)
    }

    /// Groups the faces again when anything changed since the last grouping (here or from a peer).
    pub async fn regroup(&self) -> Result<(), DomainError> {
        let _guard = self.grouping.lock().await;
        let Some(input) = self.store.grouping_input().await? else {
            return Ok(());
        };
        let revision = input.revision;
        let groups = tokio::task::spawn_blocking(move || {
            group_faces(&input.faces, &input.people, &input.labels, &input.assigned)
        })
        .await
        .map_err(|error| {
            DomainError::new(
                "internal_error",
                format!("Grouping failed: {error}"),
                Default::default(),
            )
        })?;
        self.store.save_groups(&groups, revision).await
    }

    /// The people and pets to show: named ones (alphabetical), then unnamed groups that matter ([`is_listed`], largest
    /// first). Hidden ones only with `include_hidden`.
    pub async fn list(&self, include_hidden: bool) -> Result<Vec<GroupSummary>, DomainError> {
        self.regroup().await?;
        let mut groups: Vec<GroupSummary> = self
            .store
            .groups()
            .await?
            .into_iter()
            .filter(|group| include_hidden || !group.hidden)
            .filter(is_listed)
            .collect();
        groups.sort_by(|a, b| match (&a.name, &b.name) {
            (Some(x), Some(y)) => x.to_lowercase().cmp(&y.to_lowercase()).then(a.id.cmp(&b.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b
                .face_count
                .cmp(&a.face_count)
                .then(b.newest.cmp(&a.newest))
                .then(a.id.cmp(&b.id)),
        });
        Ok(groups)
    }

    /// The group or person `id` resolves to (a merged person shows the one it was merged into).
    pub async fn resolve(&self, id: &str) -> Result<String, DomainError> {
        let mut current = id.to_string();
        for _ in 0..16 {
            match self.store.person(&current).await? {
                Some(person) if person.deleted_at.is_some() => return Err(not_found(id)),
                Some(PersonRow {
                    merged_into: Some(next),
                    ..
                }) => current = next,
                _ => return Ok(current),
            }
        }
        Err(not_found(id))
    }

    pub async fn get(&self, id: &str) -> Result<GroupSummary, DomainError> {
        self.regroup().await?;
        let id = self.resolve(id).await?;
        if let Some(found) = self.store.groups().await?.into_iter().find(|group| group.id == id) {
            return Ok(found);
        }
        // A named person whose faces are all gone still exists.
        match self.store.person(&id).await? {
            Some(person) => Ok(GroupSummary {
                id: person.id.clone(),
                person_id: Some(person.id),
                name: person.name,
                hidden: person.hidden,
                face_count: 0,
                photo_count: 0,
                day_count: 0,
                kind: SubjectKind::Person,
                cover: None,
                newest: None,
            }),
            None => Err(not_found(&id)),
        }
    }

    pub async fn photos(&self, id: &str, offset: i64, limit: i64) -> Result<Vec<String>, DomainError> {
        let id = self.resolve(id).await?;
        self.store.group_photos(&id, offset, limit).await
    }

    /// The faces and pets of one photo. A pet that is not worth showing yet (a stray dog) comes without its group.
    pub async fn asset_faces(&self, asset_id: &str) -> Result<Vec<AssetFace>, DomainError> {
        self.regroup().await?;
        let mut faces = self.store.asset_faces(asset_id).await?;
        let unnamed = |face: &AssetFace| face.kind.is_pet() && face.person_id.is_none() && face.group_id.is_some();
        if faces.iter().any(unnamed) {
            let listed: BTreeSet<String> = self
                .store
                .groups()
                .await?
                .into_iter()
                .filter(is_listed)
                .map(|group| group.id)
                .collect();
            for face in faces.iter_mut().filter(|face| unnamed(face)) {
                if face.group_id.as_ref().is_some_and(|group| !listed.contains(group)) {
                    face.group_id = None;
                }
            }
        }
        Ok(faces)
    }

    /// Names a group (which becomes a person) or renames a person. Returns the person id.
    pub async fn rename(&self, id: &str, name: &str) -> Result<String, DomainError> {
        let Some(name) = clean_name(name) else {
            return Err(DomainError::validation_failed("A name is required", None));
        };
        let id = self.resolve(id).await?;
        if let Some(mut person) = self.store.person(&id).await? {
            person.name = Some(name);
            self.store.save_person(&person).await?;
            return Ok(id);
        }
        let person_id = self.adopt(&id, Some(name), false).await?;
        self.regroup().await?;
        Ok(person_id)
    }

    /// Hides or shows a person or group (a group becomes an unnamed person to remember it).
    pub async fn set_hidden(&self, id: &str, hidden: bool) -> Result<String, DomainError> {
        let id = self.resolve(id).await?;
        if let Some(mut person) = self.store.person(&id).await? {
            person.hidden = hidden;
            self.store.save_person(&person).await?;
            return Ok(id);
        }
        let person_id = self.adopt(&id, None, hidden).await?;
        self.regroup().await?;
        Ok(person_id)
    }

    /// A new person for the faces of unnamed group `group_id`, every face labelled as them.
    async fn adopt(&self, group_id: &str, name: Option<String>, hidden: bool) -> Result<String, DomainError> {
        let faces = self.store.group_faces(group_id).await?;
        if faces.is_empty() {
            return Err(not_found(group_id));
        }
        let person = PersonRow {
            id: format!("person_{}", uuid::Uuid::new_v4().simple()),
            name,
            hidden,
            merged_into: None,
            created_at: self.clock.now(),
            deleted_at: None,
        };
        self.store.save_person(&person).await?;
        self.label(&faces, &person.id, Verdict::Is).await?;
        self.store.assign_faces(&faces, &person.id).await?;
        Ok(person.id)
    }

    /// Puts `source` together with `target`; returns the id of the result (the named side keeps its name).
    pub async fn merge(&self, source: &str, target: &str) -> Result<String, DomainError> {
        let (source, target) = (self.resolve(source).await?, self.resolve(target).await?);
        if source == target {
            return Ok(target);
        }
        self.check_same_side(&source, &target).await?;
        let source_person = self.store.person(&source).await?;
        let target_person = self.store.person(&target).await?;
        let result = match (source_person, target_person) {
            (Some(mut from), Some(_)) => {
                from.merged_into = Some(target.clone());
                self.store.save_person(&from).await?;
                target
            }
            (None, Some(_)) => {
                self.move_group(&source, &target).await?;
                target
            }
            (Some(_), None) => {
                self.move_group(&target, &source).await?;
                source
            }
            (None, None) => {
                let faces = self.store.group_faces(&source).await?;
                self.store.assign_faces(&faces, &target).await?;
                target
            }
        };
        self.regroup().await?;
        Ok(result)
    }

    /// A person and a pet are never one.
    async fn check_same_side(&self, a: &str, b: &str) -> Result<(), DomainError> {
        let groups = self.store.groups().await?;
        let side = |id: &str| {
            groups
                .iter()
                .find(|group| group.id == id)
                .map(|group| group.kind.is_pet())
        };
        match (side(a), side(b)) {
            (Some(a), Some(b)) if a != b => Err(DomainError::validation_failed(
                "A person and a pet cannot be put together",
                None,
            )),
            _ => Ok(()),
        }
    }

    /// Unnamed groups that may be a named pet, to ask about ("¿Es Luna?"): most photos first.
    pub async fn suggestions(&self) -> Result<Vec<PeopleSuggestion>, DomainError> {
        self.regroup().await?;
        let groups: HashMap<String, GroupSummary> = self
            .store
            .groups()
            .await?
            .into_iter()
            .map(|group| (group.id.clone(), group))
            .collect();
        let named: BTreeSet<String> = groups
            .values()
            .filter(|group| group.name.is_some() && !group.hidden && group.kind.is_pet())
            .map(|group| group.id.clone())
            .collect();
        if named.is_empty() {
            return Ok(Vec::new());
        }
        let input = self.store.pets_input().await?;
        let found = tokio::task::spawn_blocking(move || {
            suggest_pets(&input.faces, &input.people, &input.labels, &input.assigned, &named)
        })
        .await
        .map_err(|error| {
            DomainError::new(
                "internal_error",
                format!("Suggestions failed: {error}"),
                Default::default(),
            )
        })?;
        let mut suggestions = Vec::with_capacity(found.len());
        for suggestion in found {
            let Some(group) = groups.get(&suggestion.group_id) else {
                continue;
            };
            let mut faces = suggestion.faces;
            faces.truncate(MAX_SUGGESTION_FACES);
            suggestions.push(PeopleSuggestion {
                samples: self
                    .store
                    .group_samples(&suggestion.group_id, SUGGESTION_SAMPLES)
                    .await?,
                id: suggestion.group_id,
                kind: group.kind,
                photo_count: group.photo_count,
                faces,
                candidates: suggestion
                    .candidates
                    .iter()
                    .filter_map(|id| groups.get(id).cloned())
                    .collect(),
            });
        }
        Ok(suggestions)
    }

    /// The answer to a question: `faces` are person `same`, or are none of `different`.
    pub async fn answer_suggestion(
        &self,
        faces: &[(String, u32)],
        same: Option<&str>,
        different: &[String],
    ) -> Result<(), DomainError> {
        if same.is_none() && different.is_empty() {
            return Err(DomainError::validation_failed("An answer is required", None));
        }
        let mut rejected = Vec::with_capacity(different.len());
        for id in different {
            rejected.push(self.known_person(id).await?);
        }
        if let Some(same) = same {
            let same = self.known_person(same).await?;
            let pet = self
                .store
                .groups()
                .await?
                .iter()
                .find(|group| group.id == same)
                .map(|group| group.kind.is_pet());
            if pet.is_some_and(|pet| faces.iter().any(|(_, idx)| is_pet_index(*idx) != pet)) {
                return Err(DomainError::validation_failed(
                    "A person and a pet cannot be put together",
                    None,
                ));
            }
            self.label(faces, &same, Verdict::Is).await?;
            self.store.assign_faces(faces, &same).await?;
        }
        for person in &rejected {
            self.label(faces, person, Verdict::IsNot).await?;
        }
        self.regroup().await
    }

    /// Forgets what `faces` were said to be about `people`. The ones that are in one of them leave it together.
    pub async fn undo_suggestion(&self, faces: &[(String, u32)], people: &[String]) -> Result<(), DomainError> {
        let mut ids: BTreeSet<String> = people.iter().cloned().collect();
        for id in people {
            ids.insert(self.known_person(id).await?);
        }
        for (asset_id, indexes) in by_asset(faces) {
            let mut labels = self.store.labels(asset_id).await?;
            let before = labels.len();
            labels.retain(|label| !(indexes.contains(&label.idx) && ids.contains(&label.person_id)));
            if labels.len() != before {
                self.save_labels(asset_id, &labels, &indexes).await?;
            }
        }
        let asked: BTreeSet<&(String, u32)> = faces.iter().collect();
        let mut leaving: Vec<(String, u32)> = Vec::new();
        for id in &ids {
            let members = self.store.group_faces(id).await?;
            leaving.extend(members.into_iter().filter(|face| asked.contains(face)));
        }
        leaving.sort();
        leaving.dedup();
        if let Some((asset_id, idx)) = leaving.first() {
            let group = unnamed_group_id(asset_id, *idx);
            self.store.assign_faces(&leaving, &group).await?;
        }
        self.regroup().await
    }

    /// The live person `id` resolves to; unnamed groups are not people yet.
    async fn known_person(&self, id: &str) -> Result<String, DomainError> {
        let id = self.resolve(id).await?;
        match self.store.person(&id).await? {
            Some(_) => Ok(id),
            None => Err(not_found(&id)),
        }
    }

    /// Faces of unnamed group `group` become person `person`'s.
    async fn move_group(&self, group: &str, person: &str) -> Result<(), DomainError> {
        let faces = self.store.group_faces(group).await?;
        self.label(&faces, person, Verdict::Is).await?;
        self.store.assign_faces(&faces, person).await
    }

    /// Undoes a merge of person `id` (they come back with the faces labelled as them).
    pub async fn unmerge(&self, id: &str) -> Result<String, DomainError> {
        let Some(mut person) = self.store.person(id).await? else {
            return Err(not_found(id));
        };
        if person.merged_into.take().is_some() {
            self.store.save_person(&person).await?;
            self.regroup().await?;
        }
        Ok(person.id)
    }

    /// "Not this person": the faces leave the person or group (`asset_id:idx` keys).
    pub async fn remove_faces(&self, id: &str, faces: &[(String, u32)]) -> Result<(), DomainError> {
        let id = self.resolve(id).await?;
        if self.store.person(&id).await?.is_some() {
            self.label(faces, &id, Verdict::IsNot).await?;
        } else {
            // Unnamed groups have no synced identity: each face waits alone on this device.
            for (asset_id, idx) in faces {
                let alone = unnamed_group_id(asset_id, *idx);
                self.store.assign_faces(&[(asset_id.clone(), *idx)], &alone).await?;
            }
        }
        self.regroup().await
    }

    /// Undoes [`PeopleService::remove_faces`].
    pub async fn restore_faces(&self, id: &str, faces: &[(String, u32)]) -> Result<(), DomainError> {
        let id = self.resolve(id).await?;
        if self.store.person(&id).await?.is_some() {
            self.label(faces, &id, Verdict::Is).await?;
        }
        self.store.assign_faces(faces, &id).await?;
        self.regroup().await
    }

    /// Labels `faces` as (`Is`) or not (`IsNot`) `person_id`, replacing what they said about that person (and, for
    /// `Is`, any other person), and publishes each changed photo's corrections.
    async fn label(&self, faces: &[(String, u32)], person_id: &str, verdict: Verdict) -> Result<(), DomainError> {
        for (asset_id, indexes) in by_asset(faces) {
            let mut labels = self.store.labels(asset_id).await?;
            labels.retain(|label| {
                !indexes.contains(&label.idx)
                    || (label.person_id != person_id && !(verdict == Verdict::Is && label.verdict == Verdict::Is))
            });
            labels.extend(indexes.iter().map(|idx| FaceLabel {
                asset_id: asset_id.to_string(),
                idx: *idx,
                person_id: person_id.to_string(),
                verdict,
            }));
            self.save_labels(asset_id, &labels, &indexes).await?;
        }
        Ok(())
    }

    /// Stores every correction of one photo and publishes the kinds that `changed` indexes are of.
    async fn save_labels(&self, asset_id: &str, labels: &[FaceLabel], changed: &[u32]) -> Result<(), DomainError> {
        self.store.set_labels(asset_id, labels).await?;
        let Some(recorder) = &self.recorder else {
            return Ok(());
        };
        let mut published = Ok(());
        if changed.iter().any(|idx| !is_pet_index(*idx)) {
            published = recorder.record_face_labels(asset_id, labels).await;
        }
        if changed.iter().any(|idx| is_pet_index(*idx)) {
            published = published.and(recorder.record_pet_labels(asset_id, labels).await);
        }
        if let Err(error) = published {
            tracing::warn!(target: LOGGER, "Could not publish the corrections of a photo: {}", error.code);
        }
        Ok(())
    }

    /// Turns People on or off on this device. Off stops analysis; nothing is deleted.
    pub async fn set_enabled(&self, enabled: bool) -> Result<(), DomainError> {
        self.store.set_enabled(enabled).await
    }

    /// Deletes every person, face and correction on every device, and turns People off here.
    pub async fn delete_all(&self) -> Result<i64, DomainError> {
        self.store.set_enabled(false).await?;
        let assets = self.store.delete_all().await?;
        if let Some(recorder) = &self.recorder {
            for asset_id in &assets {
                if let Err(error) = recorder.clear_faces(asset_id).await {
                    tracing::warn!(target: LOGGER, "Could not publish a cleared photo: {}", error.code);
                }
            }
        }
        Ok(assets.len() as i64)
    }
}

/// Whether a group is worth showing: somebody named it, or it is more than a stranger or a stray dog passing by.
fn is_listed(group: &GroupSummary) -> bool {
    group.name.is_some()
        || group.hidden
        || if group.kind.is_pet() {
            group.photo_count >= MIN_LISTED_PET_PHOTOS && group.day_count >= MIN_LISTED_PET_DAYS
        } else {
            group.face_count >= MIN_LISTED_GROUP_FACES as i64
        }
}

fn by_asset(faces: &[(String, u32)]) -> BTreeMap<&str, Vec<u32>> {
    let mut found: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for (asset_id, idx) in faces {
        found.entry(asset_id.as_str()).or_default().push(*idx);
    }
    found
}

/// `asset_id:idx` keys as pairs; malformed keys are left out.
pub fn parse_face_keys(keys: &[String]) -> Vec<(String, u32)> {
    let mut seen: HashMap<(String, u32), ()> = HashMap::new();
    keys.iter()
        .filter_map(|key| bento_domain::people::split_face_key(key))
        .map(|(asset_id, idx)| (asset_id.to_string(), idx))
        .filter(|pair| seen.insert(pair.clone(), ()).is_none())
        .collect()
}
