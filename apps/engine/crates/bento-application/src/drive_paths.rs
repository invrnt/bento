//! Address the Drive by path (`api/cli-endpoints.md`): resolve, mkdir -p, bounded tree, id -> path, sha256 lookup.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bento_domain::assets::Asset;
use bento_domain::drive::Folder;
use bento_domain::drive_paths::{
    DriveNodeKind, DrivePath, DriveRef, PathCandidate, ROOT_PATH, format_drive_path, name_matches, sort_key,
};
use bento_domain::errors::DomainError;
use bento_domain::spaces::{ALL_SPACES, PERSONAL_SPACE_ID, SpaceScope, require_same_space};
use bento_ports::drive_paths::{AssetTreeQueryPort, FolderTreeQueryPort};

use crate::drive::{CreateFolderCommand, DriveUseCases};

pub const MAX_BATCH_IDS: usize = 500;
pub const MAX_TREE_DEPTH: usize = 20;
pub const DEFAULT_TREE_DEPTH: usize = 3;
pub const MAX_TREE_NODES: usize = 10_000;
pub const DEFAULT_TREE_NODES: usize = 2_000;

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedDriveItem {
    pub kind: DriveNodeKind,
    pub path: String,
    pub folder: Option<Folder>,
    pub asset: Option<Asset>,
    /// Folders from the root down to the item's folder (the folder itself for a folder).
    pub breadcrumbs: Vec<Folder>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnsureFolderResult {
    pub folder: Option<Folder>,
    pub path: String,
    pub created: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DriveTreeNode {
    pub kind: DriveNodeKind,
    pub name: String,
    pub path: String,
    pub folder: Option<Folder>,
    pub asset: Option<Asset>,
    /// `None` when not expanded (depth or node limit); see `has_more`.
    pub children: Option<Vec<DriveTreeNode>>,
    pub has_more: bool,
}

impl DriveTreeNode {
    pub fn id(&self) -> Option<&str> {
        if let Some(folder) = &self.folder {
            return Some(&folder.id);
        }
        self.asset.as_ref().map(|asset| asset.id.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DriveTreeResult {
    pub root: DriveTreeNode,
    pub truncated: bool,
    pub nodes: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrivePathsResult {
    pub paths: HashMap<String, String>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LookupMatch {
    pub asset: Asset,
    pub path: String,
}

/// Root-to-folder chains; `None` when an ancestor is trashed or missing.
type FolderChains = HashMap<String, Option<Vec<Folder>>>;

/// A tree node while the tree is built level by level (children are indexes into the arena).
struct Slot {
    kind: DriveNodeKind,
    name: String,
    path: String,
    folder: Option<Folder>,
    asset: Option<Asset>,
    children: Option<Vec<usize>>,
    has_more: bool,
}

impl Slot {
    fn id(&self) -> Option<String> {
        if let Some(folder) = &self.folder {
            return Some(folder.id.clone());
        }
        self.asset.as_ref().map(|asset| asset.id.clone())
    }

    fn folder(folder: &Folder, path: String) -> Self {
        Slot {
            kind: DriveNodeKind::Folder,
            name: folder.name.clone(),
            path,
            folder: Some(folder.clone()),
            asset: None,
            children: None,
            has_more: false,
        }
    }

    fn asset(asset: &Asset, path: String) -> Self {
        Slot {
            kind: DriveNodeKind::Asset,
            name: asset.filename.clone(),
            path,
            folder: None,
            asset: Some(asset.clone()),
            children: None,
            has_more: false,
        }
    }
}

fn slot(slots: &mut [Option<Slot>], index: usize) -> &mut Slot {
    slots[index].as_mut().expect("tree slots stay filled while building")
}

fn build_node(slots: &mut Vec<Option<Slot>>, index: usize) -> DriveTreeNode {
    let slot = slots[index].take().expect("each tree slot is built once");
    let children = slot
        .children
        .map(|indexes| indexes.into_iter().map(|child| build_node(slots, child)).collect());
    DriveTreeNode {
        kind: slot.kind,
        name: slot.name,
        path: slot.path,
        folder: slot.folder,
        asset: slot.asset,
        children,
        has_more: slot.has_more,
    }
}

pub struct DrivePathUseCases {
    folders: Arc<dyn FolderTreeQueryPort>,
    assets: Arc<dyn AssetTreeQueryPort>,
    drive: Arc<DriveUseCases>,
    /// Serializes `ensure` in this process so concurrent mkdir -p calls never create sibling duplicates.
    ensure_lock: tokio::sync::Mutex<()>,
}

impl DrivePathUseCases {
    pub fn new(
        folders: Arc<dyn FolderTreeQueryPort>,
        assets: Arc<dyn AssetTreeQueryPort>,
        drive: Arc<DriveUseCases>,
    ) -> Self {
        Self {
            folders,
            assets,
            drive,
            ensure_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// `space` is the space a path starts in (`None`: the personal one); an id is looked up in its own space, which
    /// must be mounted, and be `space` when one is given.
    pub async fn resolve(&self, reference: DriveRef, space: Option<&str>) -> Result<ResolvedDriveItem, DomainError> {
        match reference {
            DriveRef::Id(id_ref) => {
                let resolved = self.resolve_id(&id_ref.id).await?;
                self.require_space_of(&resolved, space).await?;
                Ok(resolved)
            }
            DriveRef::Path(path) => {
                let scope = self.drive.spaces().scope(space, false).await?;
                self.resolve_path(&path, &scope).await
            }
        }
    }

    pub async fn ensure_folder(
        &self,
        reference: DriveRef,
        space: Option<&str>,
    ) -> Result<EnsureFolderResult, DomainError> {
        let path = match reference {
            DriveRef::Id(id_ref) => {
                let resolved = self.resolve(DriveRef::Id(id_ref), space).await?;
                if resolved.kind == DriveNodeKind::Asset {
                    return Err(DomainError::validation_failed(
                        "Path is not a folder",
                        bento_domain::details! {"reason" => "not_a_folder", "path" => resolved.path},
                    ));
                }
                return Ok(EnsureFolderResult {
                    folder: resolved.folder,
                    path: resolved.path,
                    created: Vec::new(),
                });
            }
            DriveRef::Path(path) => path,
        };
        let scope = self.drive.spaces().scope(space, false).await?;
        let _guard = self.ensure_lock.lock().await;
        let mut parent: Option<Folder> = None;
        let mut created: Vec<String> = Vec::new();
        for segment in &path.segments {
            let existing = if created.is_empty() {
                self.matching_folders(parent.as_ref(), segment, &scope).await?
            } else {
                Vec::new()
            };
            if let Some(oldest) = existing
                .into_iter()
                .min_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)))
            {
                parent = Some(oldest);
                continue;
            }
            let folder = self
                .drive
                .create_folder(CreateFolderCommand {
                    name: segment.clone(),
                    parent_id: parent.as_ref().map(|folder| folder.id.clone()),
                    space_id: Some(scope.id().to_string()),
                })
                .await?;
            created.push(folder.id.clone());
            parent = Some(folder);
        }
        Ok(EnsureFolderResult {
            folder: parent,
            path: path.canonical(),
            created,
        })
    }

    pub async fn tree(
        &self,
        reference: DriveRef,
        depth: i64,
        include_assets: bool,
        max_nodes: i64,
        space: Option<&str>,
    ) -> Result<DriveTreeResult, DomainError> {
        if !(1..=MAX_TREE_DEPTH as i64).contains(&depth) {
            return Err(DomainError::validation_failed(
                "Invalid tree depth",
                bento_domain::details! {"reason" => "depth", "max" => MAX_TREE_DEPTH},
            ));
        }
        if !(1..=MAX_TREE_NODES as i64).contains(&max_nodes) {
            return Err(DomainError::validation_failed(
                "Invalid tree node limit",
                bento_domain::details! {"reason" => "max_nodes", "max" => MAX_TREE_NODES},
            ));
        }
        let resolved = self.resolve(reference, space).await?;
        // Everything below a folder is in its space; the root is the root of the one asked for.
        let scope = match &resolved.folder {
            Some(folder) => SpaceScope::one(folder.space_id.as_str()),
            None => self.drive.spaces().scope(space, false).await?,
        };
        if let Some(asset) = &resolved.asset {
            let root = build_node(&mut vec![Some(Slot::asset(asset, resolved.path.clone()))], 0);
            return Ok(DriveTreeResult {
                root,
                truncated: false,
                nodes: 1,
            });
        }
        let mut slots: Vec<Option<Slot>> = vec![Some(Slot {
            kind: resolved.kind,
            name: resolved
                .folder
                .as_ref()
                .map_or_else(|| ROOT_PATH.to_string(), |folder| folder.name.clone()),
            path: resolved.path.clone(),
            folder: resolved.folder.clone(),
            asset: None,
            children: None,
            has_more: false,
        })];
        let mut nodes: i64 = 1;
        let mut truncated = false;
        let mut out_of_budget = false;
        let mut level: Vec<usize> = vec![0];
        for _ in 0..depth {
            if level.is_empty() {
                break;
            }
            if nodes >= max_nodes {
                out_of_budget = true;
                break;
            }
            let parent_ids: Vec<Option<String>> = level.iter().map(|index| slot(&mut slots, *index).id()).collect();
            let child_folders = self.folders.list_children(&parent_ids, &scope).await?;
            let remaining = max_nodes - nodes;
            let child_assets = if include_assets {
                self.assets
                    .list_in_folders(&parent_ids, Some(remaining + 1), &scope)
                    .await?
            } else {
                Vec::new()
            };
            // A capped asset query is complete only for folder ids sorting below its last row's.
            let capped = child_assets.len() as i64 > remaining;
            let last_folder_id = if capped {
                child_assets.last().and_then(|asset| asset.folder_id.clone())
            } else {
                None
            };
            let folders_by_parent = group(&child_folders, |folder| folder.parent_id.clone());
            let assets_by_parent = group(&child_assets, |asset| asset.folder_id.clone());
            let mut next_level: Vec<usize> = Vec::new();
            for &node_index in &level {
                let node_id = slot(&mut slots, node_index).id();
                slot(&mut slots, node_index).children = Some(Vec::new());
                let mut kids: Vec<Slot> = Vec::new();
                let mut folders: Vec<&Folder> = folders_by_parent.get(&node_id).cloned().unwrap_or_default();
                folders.sort_by_key(|folder| sort_key(&folder.name, &folder.id));
                let node_path = slot(&mut slots, node_index).path.clone();
                kids.extend(
                    folders
                        .into_iter()
                        .map(|folder| Slot::folder(folder, child_path(&node_path, &folder.name))),
                );
                let mut assets: Vec<&Asset> = assets_by_parent.get(&node_id).cloned().unwrap_or_default();
                assets.sort_by_key(|asset| sort_key(&asset.filename, &asset.id));
                kids.extend(
                    assets
                        .into_iter()
                        .map(|asset| Slot::asset(asset, child_path(&node_path, &asset.filename))),
                );
                for kid in kids {
                    if nodes >= max_nodes {
                        slot(&mut slots, node_index).has_more = true;
                        truncated = true;
                        break;
                    }
                    let is_folder = kid.kind == DriveNodeKind::Folder;
                    slots.push(Some(kid));
                    let kid_index = slots.len() - 1;
                    if let Some(children) = slot(&mut slots, node_index).children.as_mut() {
                        children.push(kid_index);
                    }
                    nodes += 1;
                    if is_folder {
                        next_level.push(kid_index);
                    }
                }
                if capped && !sorts_below(node_id.as_deref(), last_folder_id.as_deref()) {
                    slot(&mut slots, node_index).has_more = true;
                    truncated = true;
                }
            }
            level = next_level;
        }
        if !level.is_empty() {
            let ids: Vec<String> = level.iter().filter_map(|index| slot(&mut slots, *index).id()).collect();
            let mut with_children: HashSet<Option<String>> = self
                .folders
                .ids_with_children(&ids, include_assets)
                .await?
                .into_iter()
                .map(Some)
                .collect();
            let has_root = level.iter().any(|index| slot(&mut slots, *index).id().is_none());
            if has_root && self.root_has_children(include_assets, &scope).await? {
                with_children.insert(None);
            }
            for &index in &level {
                let node = slot(&mut slots, index);
                if with_children.contains(&node.id()) {
                    node.has_more = true;
                    truncated = truncated || out_of_budget;
                } else {
                    node.children = Some(Vec::new());
                }
            }
        }
        let root = build_node(&mut slots, 0);
        Ok(DriveTreeResult { root, truncated, nodes })
    }

    /// Every mounted space, or only the personal one (without a look at the others) when no item is `shared`.
    async fn readable(&self, shared: bool) -> Result<SpaceScope, DomainError> {
        if shared {
            self.drive.spaces().scope(Some(ALL_SPACES), true).await
        } else {
            Ok(SpaceScope::default())
        }
    }

    pub async fn paths_for_ids(&self, ids: &[String]) -> Result<DrivePathsResult, DomainError> {
        check_batch(ids, "ids")?;
        let unique = unique_in_order(ids);
        let mut folders = self.folders.get_many(&unique).await?;
        let shared = folders.values().any(|folder| folder.space_id != PERSONAL_SPACE_ID);
        let readable = self.readable(shared).await?;
        folders.retain(|_, folder| readable.includes(&folder.space_id));
        let asset_ids: Vec<String> = unique.iter().filter(|id| !folders.contains_key(*id)).cloned().collect();
        let mut assets = self.assets.get_many(&asset_ids).await?;
        let shared = assets.values().any(|asset| asset.space_id != PERSONAL_SPACE_ID);
        let readable = self.readable(shared).await?;
        assets.retain(|_, asset| readable.includes(&asset.space_id));
        let mut chain_ids: Vec<String> = folders.values().map(|folder| folder.id.clone()).collect();
        chain_ids.extend(assets.values().filter_map(|asset| asset.folder_id.clone()));
        let chains = self.folder_chains(&chain_ids).await?;
        let mut paths: HashMap<String, String> = HashMap::new();
        let mut missing: Vec<String> = Vec::new();
        for item_id in unique {
            let path = if folders.contains_key(&item_id) {
                chains
                    .get(&item_id)
                    .cloned()
                    .flatten()
                    .map(|chain| format_drive_path(chain.iter().map(|folder| folder.name.as_str())))
            } else if let Some(asset) = assets.get(&item_id) {
                asset_path(asset, &chains)
            } else {
                None
            };
            match path {
                Some(path) => {
                    paths.insert(item_id, path);
                }
                None => missing.push(item_id),
            }
        }
        Ok(DrivePathsResult { paths, missing })
    }

    /// The assets of one space with these bytes: the same file in another space is not a match.
    pub async fn lookup_sha256(
        &self,
        sha256s: &[String],
        scope: &SpaceScope,
    ) -> Result<HashMap<String, LookupMatch>, DomainError> {
        check_batch(sha256s, "sha256")?;
        let invalid = sha256s.iter().filter(|value| !is_sha256(value)).count();
        if invalid > 0 {
            return Err(DomainError::validation_failed(
                "Invalid sha256",
                bento_domain::details! {"reason" => "invalid_sha256", "count" => invalid},
            ));
        }
        let assets = self.assets.get_many_by_sha256(&unique_in_order(sha256s), scope).await?;
        let chain_ids: Vec<String> = assets.values().filter_map(|asset| asset.folder_id.clone()).collect();
        let chains = self.folder_chains(&chain_ids).await?;
        let mut matches = HashMap::new();
        for (sha256, asset) in assets {
            // An asset inside a trashed folder is not addressable in the Drive.
            if let Some(path) = asset_path(&asset, &chains) {
                matches.insert(sha256, LookupMatch { asset, path });
            }
        }
        Ok(matches)
    }

    async fn resolve_path(&self, path: &DrivePath, scope: &SpaceScope) -> Result<ResolvedDriveItem, DomainError> {
        let mut parent: Option<Folder> = None;
        let mut chain: Vec<Folder> = Vec::new();
        let last_index = path.segments.len().saturating_sub(1);
        for (index, segment) in path.segments.iter().enumerate() {
            let folders = self.matching_folders(parent.as_ref(), segment, scope).await?;
            let mut assets: Vec<Asset> = Vec::new();
            if index == last_index && !path.must_be_folder {
                let parent_id = parent.as_ref().map(|folder| folder.id.clone());
                assets = self
                    .assets
                    .list_in_folders(&[parent_id], None, scope)
                    .await?
                    .into_iter()
                    .filter(|asset| name_matches(&asset.filename, segment))
                    .collect();
            }
            if folders.is_empty() && assets.is_empty() {
                return Err(DomainError::path_not_found(path.canonical(), index as i64));
            }
            if folders.len() + assets.len() > 1 {
                let prefix = path.prefix(index + 1);
                let mut candidates: Vec<PathCandidate> = folders
                    .iter()
                    .map(|folder| PathCandidate {
                        id: folder.id.clone(),
                        kind: DriveNodeKind::Folder,
                        path: prefix.clone(),
                        created_at: folder.created_at,
                    })
                    .collect();
                candidates.extend(assets.iter().map(|asset| PathCandidate {
                    id: asset.id.clone(),
                    kind: DriveNodeKind::Asset,
                    path: prefix.clone(),
                    created_at: asset.created_at,
                }));
                return Err(DomainError::path_ambiguous(path.canonical(), candidates));
            }
            if let Some(asset) = assets.into_iter().next() {
                return Ok(ResolvedDriveItem {
                    kind: DriveNodeKind::Asset,
                    path: path.canonical(),
                    folder: None,
                    asset: Some(asset),
                    breadcrumbs: chain,
                });
            }
            let folder = folders.into_iter().next().expect("exactly one folder matched");
            chain.push(folder.clone());
            parent = Some(folder);
        }
        match parent {
            None => Ok(ResolvedDriveItem {
                kind: DriveNodeKind::Root,
                path: ROOT_PATH.to_string(),
                folder: None,
                asset: None,
                breadcrumbs: Vec::new(),
            }),
            Some(folder) => Ok(ResolvedDriveItem {
                kind: DriveNodeKind::Folder,
                path: path.canonical(),
                folder: Some(folder),
                asset: None,
                breadcrumbs: chain,
            }),
        }
    }

    async fn resolve_id(&self, item_id: &str) -> Result<ResolvedDriveItem, DomainError> {
        let reference = format!("id:{item_id}");
        let ids = vec![item_id.to_string()];
        let folders = self.folders.get_many(&ids).await?;
        if let Some(folder) = folders.get(item_id) {
            let chain = self.folder_chains(&ids).await?.remove(item_id).flatten();
            let Some(chain) = chain else {
                return Err(DomainError::path_not_found(reference, 0));
            };
            return Ok(ResolvedDriveItem {
                kind: DriveNodeKind::Folder,
                path: format_drive_path(chain.iter().map(|folder| folder.name.as_str())),
                folder: Some(folder.clone()),
                asset: None,
                breadcrumbs: chain,
            });
        }
        let Some(asset) = self.assets.get_many(&ids).await?.remove(item_id) else {
            return Err(DomainError::path_not_found(reference, 0));
        };
        let chain_ids: Vec<String> = asset.folder_id.iter().cloned().collect();
        let chains = self.folder_chains(&chain_ids).await?;
        let Some(path) = asset_path(&asset, &chains) else {
            return Err(DomainError::path_not_found(reference, 0));
        };
        let breadcrumbs = asset
            .folder_id
            .as_ref()
            .and_then(|folder_id| chains.get(folder_id).cloned().flatten())
            .unwrap_or_default();
        Ok(ResolvedDriveItem {
            kind: DriveNodeKind::Asset,
            path,
            folder: None,
            asset: Some(asset),
            breadcrumbs,
        })
    }

    async fn require_space_of(&self, resolved: &ResolvedDriveItem, space: Option<&str>) -> Result<(), DomainError> {
        let folder_space = resolved.folder.as_ref().map(|folder| folder.space_id.as_str());
        let item_space = folder_space.or(resolved.asset.as_ref().map(|asset| asset.space_id.as_str()));
        let Some(item_space) = item_space else {
            return Ok(());
        };
        self.drive.spaces().require_mounted(item_space).await?;
        let Some(space) = space.filter(|space| !space.trim().is_empty()) else {
            return Ok(());
        };
        let scope = self.drive.spaces().scope(Some(space), false).await?;
        require_same_space(scope.id(), item_space)
    }

    async fn root_has_children(&self, include_assets: bool, scope: &SpaceScope) -> Result<bool, DomainError> {
        if !self.folders.list_children(&[None], scope).await?.is_empty() {
            return Ok(true);
        }
        Ok(include_assets && !self.assets.list_in_folders(&[None], Some(1), scope).await?.is_empty())
    }

    async fn matching_folders(
        &self,
        parent: Option<&Folder>,
        segment: &str,
        scope: &SpaceScope,
    ) -> Result<Vec<Folder>, DomainError> {
        let children = self
            .folders
            .list_children(&[parent.map(|folder| folder.id.clone())], scope)
            .await?;
        Ok(children
            .into_iter()
            .filter(|folder| name_matches(&folder.name, segment))
            .collect())
    }

    /// Root-to-folder chains, one batch query per tree level. `None` when an ancestor is trashed or missing.
    async fn folder_chains(&self, folder_ids: &[String]) -> Result<FolderChains, DomainError> {
        let mut known: HashMap<String, Folder> = HashMap::new();
        let mut unavailable: HashSet<String> = HashSet::new();
        let mut frontier: HashSet<String> = folder_ids.iter().cloned().collect();
        while !frontier.is_empty() {
            let mut batch: Vec<String> = frontier.iter().cloned().collect();
            batch.sort();
            let found = self.folders.get_many(&batch).await?;
            for id in &frontier {
                if !found.contains_key(id) {
                    unavailable.insert(id.clone());
                }
            }
            frontier = found
                .values()
                .filter_map(|folder| folder.parent_id.clone())
                .filter(|parent_id| {
                    !known.contains_key(parent_id) && !unavailable.contains(parent_id) && !found.contains_key(parent_id)
                })
                .collect();
            known.extend(found);
        }
        let mut chains: FolderChains = HashMap::new();
        for folder_id in folder_ids {
            let mut chain: Vec<Folder> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            let mut current: Option<String> = Some(folder_id.clone());
            while let Some(id) = current.clone() {
                let Some(folder) = known.get(&id) else {
                    break;
                };
                if !seen.insert(id) {
                    break;
                }
                chain.push(folder.clone());
                current = folder.parent_id.clone();
            }
            chain.reverse();
            chains.insert(folder_id.clone(), if current.is_none() { Some(chain) } else { None });
        }
        Ok(chains)
    }
}

fn asset_path(asset: &Asset, chains: &FolderChains) -> Option<String> {
    let Some(folder_id) = &asset.folder_id else {
        return Some(format_drive_path([asset.filename.as_str()]));
    };
    let chain = chains.get(folder_id)?.as_ref()?;
    let mut names: Vec<&str> = chain.iter().map(|folder| folder.name.as_str()).collect();
    names.push(&asset.filename);
    Some(format_drive_path(names))
}

fn child_path(parent_path: &str, name: &str) -> String {
    let child = format_drive_path([name]);
    if parent_path == ROOT_PATH {
        child
    } else {
        format!("{parent_path}{child}")
    }
}

fn group<'a, T>(items: &'a [T], key: impl Fn(&T) -> Option<String>) -> HashMap<Option<String>, Vec<&'a T>> {
    let mut grouped: HashMap<Option<String>, Vec<&'a T>> = HashMap::new();
    for item in items {
        grouped.entry(key(item)).or_default().push(item);
    }
    grouped
}

/// Whether `folder_id` sorts strictly before `last` in the repository order (root first).
fn sorts_below(folder_id: Option<&str>, last: Option<&str>) -> bool {
    let Some(last) = last else {
        return false;
    };
    match folder_id {
        None => true,
        Some(folder_id) => folder_id < last,
    }
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn unique_in_order(values: &[String]) -> Vec<String> {
    let mut seen: HashSet<&String> = HashSet::new();
    values.iter().filter(|value| seen.insert(*value)).cloned().collect()
}

fn check_batch(values: &[String], field_name: &str) -> Result<(), DomainError> {
    if values.len() > MAX_BATCH_IDS {
        return Err(DomainError::validation_failed(
            format!("Too many {field_name}"),
            bento_domain::details! {"reason" => "too_many", "field" => field_name, "max" => MAX_BATCH_IDS},
        ));
    }
    if values.iter().any(String::is_empty) {
        return Err(DomainError::validation_failed(
            format!("Empty value in {field_name}"),
            bento_domain::details! {"reason" => "empty_value", "field" => field_name},
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::{DateTime, Duration, Utc};
    use parking_lot::Mutex;
    use serde_json::{Value, json};

    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_domain::drive_paths::{DriveIdRef, parse_drive_path};

    use crate::photo_placement::test_fakes::{Assets, Clock, Folders, Manifest, PhotoOptions, at, photo};
    use crate::spaces::access::SpaceAccess;
    use crate::spaces::access::test_support::open_spaces;

    fn t0() -> DateTime<Utc> {
        at(2026, 1, 1, 0, 0)
    }

    struct FolderQueries {
        folders: Arc<Folders>,
        assets: Arc<Assets>,
        list_children_calls: Mutex<usize>,
    }

    #[async_trait]
    impl FolderTreeQueryPort for FolderQueries {
        async fn get_many(&self, folder_ids: &[String]) -> Result<HashMap<String, Folder>, DomainError> {
            let rows = self.folders.by_id.lock();
            Ok(folder_ids
                .iter()
                .filter_map(|id| {
                    rows.get(id)
                        .filter(|folder| !folder.is_deleted())
                        .map(|folder| (id.clone(), folder.clone()))
                })
                .collect())
        }

        async fn list_children(
            &self,
            parent_ids: &[Option<String>],
            scope: &SpaceScope,
        ) -> Result<Vec<Folder>, DomainError> {
            *self.list_children_calls.lock() += 1;
            let rows = self.folders.by_id.lock();
            let mut children: Vec<Folder> = rows
                .values()
                .filter(|folder| {
                    parent_ids.contains(&folder.parent_id) && !folder.is_deleted() && scope.includes(&folder.space_id)
                })
                .cloned()
                .collect();
            children.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(children)
        }

        async fn ids_with_children(
            &self,
            folder_ids: &[String],
            include_assets: bool,
        ) -> Result<HashSet<String>, DomainError> {
            let ids: HashSet<&String> = folder_ids.iter().collect();
            let mut found: HashSet<String> = self
                .folders
                .by_id
                .lock()
                .values()
                .filter(|folder| !folder.is_deleted())
                .filter_map(|folder| folder.parent_id.clone())
                .filter(|parent| ids.contains(parent))
                .collect();
            if include_assets {
                found.extend(
                    self.assets
                        .by_id
                        .lock()
                        .values()
                        .filter(|asset| !asset.is_deleted())
                        .filter_map(|asset| asset.folder_id.clone())
                        .filter(|folder| ids.contains(folder)),
                );
            }
            Ok(found)
        }
    }

    struct AssetQueries {
        assets: Arc<Assets>,
    }

    impl AssetQueries {
        fn live(&self) -> Vec<Asset> {
            self.assets
                .by_id
                .lock()
                .values()
                .filter(|asset| !asset.is_deleted())
                .cloned()
                .collect()
        }
    }

    #[async_trait]
    impl AssetTreeQueryPort for AssetQueries {
        async fn get_many(&self, asset_ids: &[String]) -> Result<HashMap<String, Asset>, DomainError> {
            let live = self.live();
            Ok(asset_ids
                .iter()
                .filter_map(|id| {
                    live.iter()
                        .find(|asset| &asset.id == id)
                        .map(|asset| (id.clone(), asset.clone()))
                })
                .collect())
        }

        async fn get_many_by_sha256(
            &self,
            sha256s: &[String],
            scope: &SpaceScope,
        ) -> Result<HashMap<String, Asset>, DomainError> {
            let mut live = self.live();
            live.retain(|asset| scope.includes(&asset.space_id));
            live.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
            let mut found = HashMap::new();
            for asset in live {
                if sha256s.contains(&asset.metadata.sha256) {
                    found.entry(asset.metadata.sha256.clone()).or_insert(asset);
                }
            }
            Ok(found)
        }

        async fn list_in_folders(
            &self,
            folder_ids: &[Option<String>],
            limit: Option<i64>,
            scope: &SpaceScope,
        ) -> Result<Vec<Asset>, DomainError> {
            let mut rows: Vec<Asset> = self
                .live()
                .into_iter()
                .filter(|asset| folder_ids.contains(&asset.folder_id) && scope.includes(&asset.space_id))
                .collect();
            rows.sort_by(|a, b| {
                (
                    a.folder_id.is_some(),
                    a.folder_id.clone().unwrap_or_default(),
                    &a.filename,
                    &a.id,
                )
                    .cmp(&(
                        b.folder_id.is_some(),
                        b.folder_id.clone().unwrap_or_default(),
                        &b.filename,
                        &b.id,
                    ))
            });
            if let Some(limit) = limit {
                rows.truncate(usize::try_from(limit).unwrap_or(0));
            }
            Ok(rows)
        }
    }

    struct World {
        folders: Arc<Folders>,
        assets: Arc<Assets>,
        manifest: Arc<Manifest>,
        queries: Arc<FolderQueries>,
        paths: DrivePathUseCases,
    }

    impl World {
        fn empty() -> Self {
            Self::in_spaces(SpaceAccess::default())
        }

        fn in_spaces(spaces: SpaceAccess) -> Self {
            let folders = Folders::with(Vec::new());
            let assets = Assets::with(Vec::new());
            let manifest = Manifest::new();
            let drive = DriveUseCases::new(
                assets.clone(),
                folders.clone(),
                manifest.clone(),
                Clock::at(t0() + Duration::days(1)),
            );
            let drive = Arc::new(drive.with_spaces(spaces));
            let queries = Arc::new(FolderQueries {
                folders: folders.clone(),
                assets: assets.clone(),
                list_children_calls: Mutex::new(0),
            });
            let paths = DrivePathUseCases::new(
                queries.clone(),
                Arc::new(AssetQueries { assets: assets.clone() }),
                drive,
            );
            Self {
                folders,
                assets,
                manifest,
                queries,
                paths,
            }
        }

        fn new() -> Self {
            let world = Self::empty();
            world.folder("folder_a", "Docs", None, 0);
            world.folder("folder_b", "2026", Some("folder_a"), 0);
            world.asset("asset_1", "nota.txt", Some("folder_b"), '1', 0);
            world.asset("asset_root", "raiz.txt", None, '2', 0);
            world
        }

        fn folder(&self, id: &str, name: &str, parent: Option<&str>, minutes: i64) -> Folder {
            let created = t0() + Duration::minutes(minutes);
            let folder = Folder::new(id, name, parent.map(str::to_string), created, created).unwrap();
            self.folders.by_id.lock().insert(id.to_string(), folder.clone());
            folder
        }

        fn asset(&self, id: &str, name: &str, folder: Option<&str>, sha: char, minutes: i64) -> Asset {
            let created = t0() + Duration::minutes(minutes);
            let base = photo(id, created, PhotoOptions::default());
            let mut metadata = base.metadata.clone();
            metadata.original_filename = name.to_string();
            metadata.mime_type = "text/plain".to_string();
            metadata.size_bytes = 7;
            metadata.sha256 = sha.to_string().repeat(64);
            let asset = Asset {
                kind: AssetKind::Document,
                mode: AssetMode::Drive,
                folder_id: folder.map(str::to_string),
                filename: name.to_string(),
                metadata,
                created_at: created,
                updated_at: created,
                ..base
            };
            self.assets.by_id.lock().insert(id.to_string(), asset.clone());
            asset
        }

        fn trash_folder(&self, id: &str) {
            let mut rows = self.folders.by_id.lock();
            let trashed = rows[id].mark_deleted(t0());
            rows.insert(id.to_string(), trashed);
        }
    }

    fn path(text: &str) -> DriveRef {
        DriveRef::Path(parse_drive_path(text).unwrap())
    }

    fn id(text: &str) -> DriveRef {
        DriveRef::Id(DriveIdRef { id: text.to_string() })
    }

    fn details(error: &DomainError) -> Value {
        Value::Object(error.details.clone())
    }

    #[derive(Debug, PartialEq)]
    enum Shape {
        Leaf(String),
        More(String),
        Node(String, Vec<Shape>, bool),
    }

    fn shape(node: &DriveTreeNode) -> Shape {
        match &node.children {
            None if node.has_more => Shape::More(node.name.clone()),
            None => Shape::Leaf(node.name.clone()),
            Some(children) => Shape::Node(node.name.clone(), children.iter().map(shape).collect(), node.has_more),
        }
    }

    fn leaf(name: &str) -> Shape {
        Shape::Leaf(name.to_string())
    }

    fn more(name: &str) -> Shape {
        Shape::More(name.to_string())
    }

    fn node(name: &str, children: Vec<Shape>, has_more: bool) -> Shape {
        Shape::Node(name.to_string(), children, has_more)
    }

    #[tokio::test]
    async fn an_id_of_a_space_that_is_not_mounted_is_gone() {
        let world = World::in_spaces(open_spaces(&["spc_a"]));
        for (folder_id, asset_id, space_id) in [
            ("folder_a", "asset_a", "spc_a"),
            ("folder_ended", "asset_ended", "spc_ended"),
        ] {
            let folder = Folder {
                space_id: space_id.to_string(),
                ..world.folder(folder_id, "Viajes", None, 0)
            };
            world.folders.by_id.lock().insert(folder_id.to_string(), folder);
            let asset = Asset {
                space_id: space_id.to_string(),
                ..world.asset(asset_id, "nota.txt", Some(folder_id), '1', 0)
            };
            world.assets.by_id.lock().insert(asset_id.to_string(), asset);
        }

        for item in ["folder_a", "asset_a"] {
            assert!(world.paths.resolve(id(item), None).await.is_ok(), "{item}");
            assert!(world.paths.tree(id(item), 2, true, 10, None).await.is_ok(), "{item}");
        }
        for item in ["folder_ended", "asset_ended"] {
            let error = world.paths.resolve(id(item), None).await.unwrap_err();
            assert_eq!(error.code, "space_not_found", "{item}");
            let error = world.paths.tree(id(item), 2, true, 10, None).await.unwrap_err();
            assert_eq!(error.code, "space_not_found", "{item}");
        }
        let ids = ["folder_a", "asset_a", "folder_ended", "asset_ended"].map(str::to_string);
        let found = world.paths.paths_for_ids(&ids).await.unwrap();
        assert_eq!(found.paths["asset_a"], "/Viajes/nota.txt");
        assert_eq!(found.paths.len(), 2);
        assert_eq!(found.missing, ["folder_ended", "asset_ended"]);
    }

    #[tokio::test]
    async fn resolve_root_folder_and_asset() {
        let world = World::new();
        let root = world.paths.resolve(path("/"), None).await.unwrap();
        assert_eq!((root.kind, root.path.as_str()), (DriveNodeKind::Root, "/"));
        assert!(root.folder.is_none() && root.breadcrumbs.is_empty());

        let folder = world.paths.resolve(path("/Docs/2026/"), None).await.unwrap();
        assert_eq!(folder.kind, DriveNodeKind::Folder);
        assert_eq!(folder.folder.unwrap().id, "folder_b");
        assert_eq!(
            folder.breadcrumbs.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["folder_a", "folder_b"]
        );

        let asset = world.paths.resolve(path("Docs/2026/nota.txt"), None).await.unwrap();
        assert_eq!(asset.kind, DriveNodeKind::Asset);
        assert_eq!(asset.asset.unwrap().id, "asset_1");
        assert_eq!(asset.path, "/Docs/2026/nota.txt");
        assert_eq!(asset.breadcrumbs.len(), 2);
    }

    #[tokio::test]
    async fn resolve_by_id() {
        let world = World::new();
        let asset = world.paths.resolve(id("asset_1"), None).await.unwrap();
        assert_eq!(asset.path, "/Docs/2026/nota.txt");
        assert_eq!(
            asset.breadcrumbs.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["Docs", "2026"]
        );
        let folder = world.paths.resolve(id("folder_b"), None).await.unwrap();
        assert_eq!(
            (folder.kind, folder.path.as_str()),
            (DriveNodeKind::Folder, "/Docs/2026")
        );
        let root_asset = world.paths.resolve(id("asset_root"), None).await.unwrap();
        assert_eq!(root_asset.path, "/raiz.txt");
        assert!(root_asset.breadcrumbs.is_empty());
        let error = world.paths.resolve(id("nope"), None).await.unwrap_err();
        assert_eq!(error.code, "path_not_found");
        assert_eq!(details(&error), json!({"path": "id:nope", "missing_from": 0}));
    }

    #[tokio::test]
    async fn not_found_reports_first_missing_segment() {
        let world = World::new();
        let error = world.paths.resolve(path("/Docs/2027/x"), None).await.unwrap_err();
        assert_eq!(details(&error), json!({"path": "/Docs/2027/x", "missing_from": 1}));
        // Trailing slash: only folders match.
        let error = world
            .paths
            .resolve(path("/Docs/2026/nota.txt/"), None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "path_not_found");
    }

    #[tokio::test]
    async fn trashed_items_never_match() {
        let world = World::new();
        world.trash_folder("folder_b");
        assert_eq!(
            world.paths.resolve(path("/Docs/2026"), None).await.unwrap_err().code,
            "path_not_found"
        );
        // An asset whose folder is trashed is not addressable.
        assert_eq!(
            world.paths.resolve(id("asset_1"), None).await.unwrap_err().code,
            "path_not_found"
        );
        {
            let mut rows = world.assets.by_id.lock();
            let trashed = rows["asset_root"].mark_deleted(t0());
            rows.insert("asset_root".to_string(), trashed);
        }
        assert_eq!(
            world.paths.resolve(path("/raiz.txt"), None).await.unwrap_err().code,
            "path_not_found"
        );
    }

    #[tokio::test]
    async fn ambiguity() {
        let world = World::new();
        world.folder("folder_dup", "Docs", None, 5);
        let error = world.paths.resolve(path("/Docs/2026"), None).await.unwrap_err();
        assert_eq!(error.code, "path_ambiguous");
        let details = details(&error);
        assert_eq!(details["path"], json!("/Docs/2026"));
        let candidates = details["candidates"].as_array().unwrap();
        assert_eq!(
            candidates.iter().map(|c| c["id"].clone()).collect::<Vec<_>>(),
            [json!("folder_a"), json!("folder_dup")]
        );
        assert!(candidates.iter().all(|c| c["path"] == json!("/Docs")));
    }

    #[tokio::test]
    async fn folder_and_asset_with_same_name() {
        let world = World::new();
        world.asset("asset_same", "2026", Some("folder_a"), 'a', 0);
        let error = world.paths.resolve(path("/Docs/2026"), None).await.unwrap_err();
        let kinds: HashSet<String> = details(&error)["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, HashSet::from(["folder".to_string(), "asset".to_string()]));
        assert_eq!(
            world
                .paths
                .resolve(path("/Docs/2026/"), None)
                .await
                .unwrap()
                .folder
                .unwrap()
                .id,
            "folder_b"
        );
        // Only the last segment can be an asset.
        assert_eq!(
            world
                .paths
                .resolve(path("/Docs/2026/nota.txt"), None)
                .await
                .unwrap()
                .asset
                .unwrap()
                .id,
            "asset_1"
        );
    }

    #[tokio::test]
    async fn nfc_comparison() {
        let world = World::new();
        world.folder("folder_nfd", "Cafe\u{301}", None, 0);
        assert_eq!(
            world
                .paths
                .resolve(path("/Caf\u{e9}"), None)
                .await
                .unwrap()
                .folder
                .unwrap()
                .id,
            "folder_nfd"
        );
    }

    #[tokio::test]
    async fn ensure_creates_reuses_oldest_and_is_idempotent() {
        let world = World::new();
        world.folder("folder_dup", "Docs", None, -5); // older duplicate wins
        let result = world
            .paths
            .ensure_folder(path("/Docs/Nuevos/Hondo"), None)
            .await
            .unwrap();
        assert_eq!(result.path, "/Docs/Nuevos/Hondo");
        assert_eq!(result.created.len(), 2);
        let created: Vec<Folder> = result
            .created
            .iter()
            .map(|fid| world.folders.by_id.lock()[fid].clone())
            .collect();
        assert_eq!(created[0].parent_id.as_deref(), Some("folder_dup"));
        assert_eq!(created[0].name, "Nuevos");
        assert_eq!(created[1].parent_id.as_deref(), Some(created[0].id.as_str()));
        assert_eq!(result.folder.as_ref(), Some(&created[1]));
        let entity_ids: Vec<String> = world
            .manifest
            .events
            .lock()
            .iter()
            .map(|event| event.2.clone())
            .collect();
        assert_eq!(entity_ids, result.created);

        let again = world
            .paths
            .ensure_folder(path("/Docs/Nuevos/Hondo/"), None)
            .await
            .unwrap();
        assert!(again.created.is_empty());
        assert_eq!(again.folder.unwrap().id, result.folder.unwrap().id);

        // The oldest "Docs" wins even though only the newer one contains "2026".
        let other = world.paths.ensure_folder(path("/Docs/2026"), None).await.unwrap();
        assert_eq!(other.created.len(), 1);
        assert_eq!(other.folder.unwrap().parent_id.as_deref(), Some("folder_dup"));

        let root = world.paths.ensure_folder(path("/"), None).await.unwrap();
        assert!(root.folder.is_none() && root.path == "/" && root.created.is_empty());
    }

    #[tokio::test]
    async fn ensure_concurrent_calls_do_not_duplicate() {
        let world = World::new();
        let calls = (0..4).map(|_| world.paths.ensure_folder(path("/X/Y"), None));
        for result in futures::future::join_all(calls).await {
            result.unwrap();
        }
        let mut names: Vec<String> = world
            .folders
            .by_id
            .lock()
            .values()
            .filter(|folder| folder.name == "X" || folder.name == "Y")
            .map(|folder| folder.name.clone())
            .collect();
        names.sort();
        assert_eq!(names, ["X", "Y"]);
    }

    #[tokio::test]
    async fn ensure_by_id() {
        let world = World::new();
        assert_eq!(
            world.paths.ensure_folder(id("folder_b"), None).await.unwrap().path,
            "/Docs/2026"
        );
        assert_eq!(
            world.paths.ensure_folder(id("asset_1"), None).await.unwrap_err().code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn tree_depth_ordering_and_has_more() {
        let world = World::new();
        world.folder("folder_c", "alpha", None, 0);
        world.asset("asset_z", "Zeta.txt", None, 'a', 0);
        world.asset("asset_b", "beta.txt", None, 'a', 0);
        world.folder("folder_d", "deep", Some("folder_b"), 0);
        let result = world
            .paths
            .tree(path("/"), 2, true, DEFAULT_TREE_NODES as i64, None)
            .await
            .unwrap();
        assert!(!result.truncated);
        assert_eq!(
            shape(&result.root),
            node(
                "/",
                vec![
                    node("alpha", vec![], false),
                    node("Docs", vec![more("2026")], false),
                    leaf("beta.txt"),
                    leaf("raiz.txt"),
                    leaf("Zeta.txt"),
                ],
                false
            )
        );
        assert_eq!(result.nodes, 7);
        let full = world
            .paths
            .tree(path("/Docs"), 5, true, DEFAULT_TREE_NODES as i64, None)
            .await
            .unwrap();
        assert_eq!(
            shape(&full.root),
            node(
                "Docs",
                vec![node("2026", vec![node("deep", vec![], false), leaf("nota.txt")], false)],
                false
            )
        );
        let children = full.root.children.as_ref().unwrap();
        assert_eq!(children[0].children.as_ref().unwrap()[1].path, "/Docs/2026/nota.txt");

        let folders_only = world
            .paths
            .tree(path("/"), 1, false, DEFAULT_TREE_NODES as i64, None)
            .await
            .unwrap();
        assert_eq!(
            shape(&folders_only.root),
            node("/", vec![node("alpha", vec![], false), more("Docs")], false)
        );
    }

    #[tokio::test]
    async fn tree_truncation() {
        let world = World::new();
        for index in 0..6 {
            world.asset(&format!("asset_t{index}"), &format!("t{index}.txt"), None, 'a', 0);
        }
        let result = world.paths.tree(path("/"), 3, true, 4, None).await.unwrap();
        assert!(result.truncated && result.nodes == 4 && result.root.has_more);
        let names: Vec<&str> = result
            .root
            .children
            .as_ref()
            .unwrap()
            .iter()
            .map(|child| child.name.as_str())
            .collect();
        assert_eq!(names, ["Docs", "raiz.txt", "t0.txt"]);
        let only_root = world
            .paths
            .tree(path("/"), DEFAULT_TREE_DEPTH as i64, true, 1, None)
            .await
            .unwrap();
        assert!(only_root.truncated && only_root.nodes == 1 && only_root.root.has_more);
        assert!(only_root.root.children.is_none());
    }

    #[tokio::test]
    async fn tree_of_asset_and_limits() {
        let world = World::new();
        let leaf = world.paths.tree(id("asset_1"), 3, true, 2000, None).await.unwrap();
        assert_eq!((leaf.nodes, leaf.root.kind), (1, DriveNodeKind::Asset));
        assert!(leaf.root.children.is_none());
        for (depth, max_nodes) in [(0, 2000), (21, 2000), (3, 0), (3, 10_001)] {
            let error = world
                .paths
                .tree(path("/"), depth, true, max_nodes, None)
                .await
                .unwrap_err();
            assert_eq!(error.code, "validation_failed");
        }
    }

    #[tokio::test]
    async fn tree_queries_are_per_level_not_per_folder() {
        let world = World::new();
        for index in 0..30 {
            world.folder(&format!("folder_w{index}"), &format!("w{index}"), Some("folder_a"), 0);
        }
        *world.queries.list_children_calls.lock() = 0;
        world.paths.tree(path("/"), 3, true, 2000, None).await.unwrap();
        assert!(*world.queries.list_children_calls.lock() <= 4);
    }

    #[tokio::test]
    async fn paths_for_ids() {
        let world = World::new();
        world.folder("folder_trash", "Old", None, 0);
        world.trash_folder("folder_trash");
        world.folder("folder_slash", "a/b", Some("folder_a"), 0);
        let ids: Vec<String> = [
            "asset_1",
            "folder_b",
            "asset_root",
            "folder_trash",
            "nope",
            "folder_slash",
        ]
        .iter()
        .map(|id| id.to_string())
        .collect();
        let result = world.paths.paths_for_ids(&ids).await.unwrap();
        let expected: HashMap<String, String> = [
            ("asset_1", "/Docs/2026/nota.txt"),
            ("folder_b", "/Docs/2026"),
            ("asset_root", "/raiz.txt"),
            ("folder_slash", "/Docs/a\\/b"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(result.paths, expected);
        assert_eq!(result.missing, ["folder_trash", "nope"]);
        let too_many = vec!["x".to_string(); 501];
        assert_eq!(
            world.paths.paths_for_ids(&too_many).await.unwrap_err().code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn lookup_sha256() {
        let world = World::new();
        world.asset("asset_newer", "copia.txt", None, '1', 10);
        let one = "1".repeat(64);
        let two = "2".repeat(64);
        let matches = world
            .paths
            .lookup_sha256(&[one.clone(), two.clone(), "f".repeat(64)], &SpaceScope::default())
            .await
            .unwrap();
        assert_eq!(
            matches.keys().cloned().collect::<HashSet<_>>(),
            HashSet::from([one.clone(), two.clone()])
        );
        assert_eq!(matches[&one].asset.id, "asset_newer");
        assert_eq!(matches[&one].path, "/copia.txt");
        assert_eq!(matches[&two].path, "/raiz.txt");
        for bad in ["A".repeat(64), "1".repeat(63), "g".repeat(64)] {
            assert_eq!(
                world
                    .paths
                    .lookup_sha256(&[bad], &SpaceScope::default())
                    .await
                    .unwrap_err()
                    .code,
                "validation_failed"
            );
        }
        assert_eq!(
            world
                .paths
                .lookup_sha256(&vec![one; 501], &SpaceScope::default())
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn assets_in_trashed_folder_are_not_looked_up() {
        let world = World::new();
        world.trash_folder("folder_a");
        assert!(
            world
                .paths
                .lookup_sha256(&["1".repeat(64)], &SpaceScope::default())
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn tree_capped_asset_query_marks_incomplete_folders() {
        let world = World::empty();
        world.folder("folder_p1", "p1", None, 0);
        world.folder("folder_p2", "p2", None, 0);
        for index in 0..3 {
            world.asset(
                &format!("asset_p1_{index}"),
                &format!("f{index}.txt"),
                Some("folder_p1"),
                'a',
                0,
            );
            world.asset(
                &format!("asset_p2_{index}"),
                &format!("f{index}.txt"),
                Some("folder_p2"),
                'b',
                0,
            );
        }
        let result = world.paths.tree(path("/"), 2, true, 6, None).await.unwrap();
        assert!(result.truncated && result.nodes == 6);
        let children = result.root.children.as_ref().unwrap();
        let (p1, p2) = (&children[0], &children[1]);
        let names: Vec<&str> = p1.children.as_ref().unwrap().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["f0.txt", "f1.txt", "f2.txt"]);
        assert!(!p1.has_more);
        assert!(p2.children.as_ref().unwrap().is_empty() && p2.has_more);
    }
}
