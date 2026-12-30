//! People found in photos (`docs/design/people.md`): background analysis, grouping, and the corrections people
//! make (name, merge, "not this person", hide), which travel to their other devices.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_domain::people::{
    FaceLabel, FacesRecord, MIN_LISTED_GROUP_FACES, Verdict, clean_name, group_faces, unnamed_group_id,
};
use bento_domain::storage::BlobKind;
use bento_ports::people::{AssetFace, FaceAnalyzerPort, GroupSummary, PeopleCounts, PeopleStorePort, PersonRow};
use bento_ports::repositories::ClockPort;
use tokio::sync::Mutex;

use crate::media::service::{BlobRefCatalogPort, BlobSourceMaterializerPort, MaterializedPath};
use crate::sync::ports::AssetIndexRecorderPort;

const LOGGER: &str = "bento.people";
/// Photos analyzed by one `faces` job.
pub const FACES_BATCH: i64 = 16;

/// Analysis progress, as the People screen and Settings show it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PeopleStatus {
    pub enabled: bool,
    /// The face addon is installed on this device (desktop only).
    pub analyzer_available: bool,
    pub counts: PeopleCounts,
}

/// What one analysis batch did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BatchOutcome {
    pub analyzed: i64,
    /// More photos wait (the job queues the next batch).
    pub more: bool,
}

pub struct PeopleService {
    store: Arc<dyn PeopleStorePort>,
    analyzer: Option<Arc<dyn FaceAnalyzerPort>>,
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
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        materializer: Arc<dyn BlobSourceMaterializerPort>,
        recorder: Option<Arc<dyn AssetIndexRecorderPort>>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            store,
            analyzer,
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

    pub async fn status(&self) -> Result<PeopleStatus, DomainError> {
        Ok(PeopleStatus {
            enabled: self.store.enabled().await?,
            analyzer_available: self.analyzer().is_some(),
            counts: self.store.counts().await?,
        })
    }

    /// Whether a `faces` job has work: on, the addon is here, and some photo waits.
    pub async fn has_pending(&self) -> Result<bool, DomainError> {
        if self.analyzer().is_none() || !self.store.enabled().await? {
            return Ok(false);
        }
        Ok(!self.store.pending_assets(1).await?.is_empty())
    }

    /// Analyzes up to `limit` photos that wait, stores and publishes their faces, then groups again.
    pub async fn analyze_batch(&self, limit: i64) -> Result<BatchOutcome, DomainError> {
        let Some(analyzer) = self.analyzer().cloned() else {
            return Ok(BatchOutcome::default());
        };
        if !self.store.enabled().await? {
            return Ok(BatchOutcome::default());
        }
        let ids = self.store.pending_assets(limit).await?;
        let mut sources: Vec<(String, MaterializedPath)> = Vec::with_capacity(ids.len());
        for asset_id in &ids {
            let Some(preview) = self.blob_refs.latest_for_asset(asset_id, BlobKind::Preview).await? else {
                continue;
            };
            match self.materializer.materialize(&preview).await {
                Ok(path) => sources.push((asset_id.clone(), path)),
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
        let paths: Vec<&Path> = sources.iter().map(|(_, source)| source.path()).collect();
        let results = if paths.is_empty() {
            Vec::new()
        } else {
            analyzer.analyze(&paths).await?
        };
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
        drop(sources);
        self.regroup().await?;
        let more = analyzed > 0 && !self.store.pending_assets(1).await?.is_empty();
        Ok(BatchOutcome { analyzed, more })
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

    /// The people and groups to show: named people (alphabetical), then unnamed groups with enough faces (largest
    /// first). Hidden ones only with `include_hidden`.
    pub async fn list(&self, include_hidden: bool) -> Result<Vec<GroupSummary>, DomainError> {
        self.regroup().await?;
        let mut groups: Vec<GroupSummary> = self
            .store
            .groups()
            .await?
            .into_iter()
            .filter(|group| include_hidden || !group.hidden)
            .filter(|group| group.name.is_some() || group.hidden || group.face_count >= MIN_LISTED_GROUP_FACES as i64)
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

    pub async fn asset_faces(&self, asset_id: &str) -> Result<Vec<AssetFace>, DomainError> {
        self.regroup().await?;
        self.store.asset_faces(asset_id).await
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
        let mut by_asset: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
        for (asset_id, idx) in faces {
            by_asset.entry(asset_id.as_str()).or_default().push(*idx);
        }
        for (asset_id, indexes) in by_asset {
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
            self.store.set_labels(asset_id, &labels).await?;
            if let Some(recorder) = &self.recorder
                && let Err(error) = recorder.record_face_labels(asset_id, &labels).await
            {
                tracing::warn!(target: LOGGER, "Could not publish the corrections of a photo: {}", error.code);
            }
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

/// `asset_id:idx` keys as pairs; malformed keys are left out.
pub fn parse_face_keys(keys: &[String]) -> Vec<(String, u32)> {
    let mut seen: HashMap<(String, u32), ()> = HashMap::new();
    keys.iter()
        .filter_map(|key| bento_domain::people::split_face_key(key))
        .map(|(asset_id, idx)| (asset_id.to_string(), idx))
        .filter(|pair| seen.insert(pair.clone(), ()).is_none())
        .collect()
}
