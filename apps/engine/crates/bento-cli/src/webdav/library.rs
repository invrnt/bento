//! The library as the WebDAV server sees it, read through the engine's local HTTP API (the same endpoints `bento ls`,
//! `bento photos timeline` and `bento download` use). Listings are cached for a few seconds, since file managers
//! send bursts of PROPFINDs for the same folders.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::header::{HeaderMap, HeaderValue, RANGE};
use serde_json::{Value, json};

use crate::client::{BentoClient, guess_mime};
use crate::errors::CliError;
use crate::webdav::path::{FILES, Location, PHOTOS, parse_month, same_name, unique_names};

const PAGE: i64 = 200;
const CACHE_TTL: Duration = Duration::from_secs(5);
const CACHE_ENTRIES: usize = 512;
/// A month folder lists at most this many photos (a guard against a runaway cursor).
const MONTH_LIMIT: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Dir {
    Root,
    /// A Drive folder; `None` is the Drive root.
    Files(Option<String>),
    PhotosRoot,
    Year(i32),
    Month(i32, u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileInfo {
    pub asset_id: String,
    pub size: u64,
    pub content_type: String,
    /// With its quotes.
    pub etag: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Dir(Dir),
    File(FileInfo),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub kind: Kind,
    pub modified: Option<DateTime<Utc>>,
    pub created: Option<DateTime<Utc>>,
}

impl Node {
    fn dir(name: &str, dir: Dir) -> Self {
        Self {
            name: name.to_owned(),
            kind: Kind::Dir(dir),
            modified: None,
            created: None,
        }
    }
}

pub struct Library {
    api: BentoClient,
    space: Option<String>,
    cache: Mutex<HashMap<Dir, (Instant, Vec<Node>)>>,
}

fn date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value?.as_str()?)
        .ok()
        .map(|moment| moment.with_timezone(&Utc))
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// A file entry from an engine asset; `modified` is its capture date in Photos and its last change in Files.
fn file_node(asset: &Value, photos: bool) -> (String, Node) {
    let id = text(asset, "id");
    let name = text(asset, "filename");
    let size = asset.get("size_bytes").and_then(Value::as_u64).unwrap_or(0);
    let mime = text(asset, "mime_type");
    let content_type = if mime.is_empty() { guess_mime(&name) } else { mime };
    let tag = asset
        .get("sha256")
        .and_then(Value::as_str)
        .filter(|sha| sha.len() >= 16)
        .map_or_else(|| id.clone(), |sha| sha[..16].to_owned());
    let updated = date(asset.get("updated_at"));
    let modified = if photos {
        date(asset.get("taken_at")).or(updated)
    } else {
        updated
    };
    let node = Node {
        name: String::new(),
        kind: Kind::File(FileInfo {
            asset_id: id.clone(),
            size,
            content_type,
            etag: format!("\"{tag}-{size}\""),
        }),
        modified,
        created: date(asset.get("created_at")),
    };
    (name, node)
}

/// Gives `nodes` (paired with their raw names and an id fallback) their unique WebDAV names.
fn named(raw: Vec<(String, String, Node)>) -> Vec<Node> {
    let pairs: Vec<(String, String)> = raw.iter().map(|(name, id, _)| (name.clone(), id.clone())).collect();
    unique_names(&pairs)
        .into_iter()
        .zip(raw)
        .map(|(name, (_, _, mut node))| {
            node.name = name;
            node
        })
        .collect()
}

pub fn not_found() -> CliError {
    CliError::new("path_not_found", "Not found", serde_json::Map::new(), None)
}

impl Library {
    pub fn new(api: BentoClient, space: Option<String>) -> Self {
        Self {
            api,
            space,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// The node at `location`, or `path_not_found`.
    pub async fn stat(&self, location: &Location) -> Result<Node, CliError> {
        match location {
            Location::Root => Ok(Node::dir("", Dir::Root)),
            Location::Missing => Err(not_found()),
            Location::Files(segments) => {
                let mut node = Node::dir(FILES, Dir::Files(None));
                for segment in segments {
                    let Kind::Dir(dir) = &node.kind else {
                        return Err(not_found());
                    };
                    node = self.child(dir, segment).await?;
                }
                Ok(node)
            }
            Location::PhotosRoot => Ok(Node::dir(PHOTOS, Dir::PhotosRoot)),
            Location::PhotosYear(year) => self.child(&Dir::PhotosRoot, &year.to_string()).await,
            Location::PhotosMonth(year, month) => self.child(&Dir::Year(*year), &format!("{month:02}")).await,
            Location::PhotosItem(year, month, name) => self.child(&Dir::Month(*year, *month), name).await,
        }
    }

    async fn child(&self, dir: &Dir, segment: &str) -> Result<Node, CliError> {
        self.children(dir)
            .await?
            .into_iter()
            .find(|node| same_name(&node.name, segment))
            .ok_or_else(not_found)
    }

    pub async fn children(&self, dir: &Dir) -> Result<Vec<Node>, CliError> {
        if let Some((at, nodes)) = self.cache.lock().expect("cache").get(dir)
            && at.elapsed() < CACHE_TTL
        {
            return Ok(nodes.clone());
        }
        let nodes = match dir {
            Dir::Root => vec![Node::dir(FILES, Dir::Files(None)), Node::dir(PHOTOS, Dir::PhotosRoot)],
            Dir::Files(folder_id) => self.folder(folder_id.as_deref()).await?,
            Dir::PhotosRoot => self.years().await?,
            Dir::Year(year) => self.months(*year).await?,
            Dir::Month(year, month) => self.month(*year, *month).await?,
        };
        let mut cache = self.cache.lock().expect("cache");
        if cache.len() >= CACHE_ENTRIES {
            cache.clear();
        }
        cache.insert(dir.clone(), (Instant::now(), nodes.clone()));
        Ok(nodes)
    }

    async fn folder(&self, folder_id: Option<&str>) -> Result<Vec<Node>, CliError> {
        let mut raw = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = self
                .api
                .get(
                    "/drive/items",
                    Some(json!({"folder_id": folder_id, "cursor": cursor, "limit": PAGE, "space": self.space})),
                )
                .await?;
            for item in page.get("items").and_then(Value::as_array).into_iter().flatten() {
                let id = text(item, "id");
                if item.get("type").and_then(Value::as_str) == Some("folder") {
                    let folder = item.get("folder").cloned().unwrap_or(Value::Null);
                    let node = Node {
                        name: String::new(),
                        kind: Kind::Dir(Dir::Files(Some(id.clone()))),
                        modified: date(item.get("updated_at")),
                        created: date(folder.get("created_at")),
                    };
                    raw.push((text(item, "name"), id, node));
                } else if let Some(asset) = item.get("asset").filter(|asset| asset.is_object()) {
                    let (name, node) = file_node(asset, false);
                    let name = Some(text(item, "name")).filter(|n| !n.is_empty()).unwrap_or(name);
                    raw.push((name, id, node));
                }
            }
            cursor = page
                .get("next_cursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty())
                .map(ToOwned::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        // Folders first, then the oldest first: the item that was there first keeps the plain name.
        raw.sort_by_cached_key(|(_, id, node)| (matches!(node.kind, Kind::File(_)), node.created, id.clone()));
        Ok(named(raw))
    }

    /// `(year, month, count, first_cursor)` of every month with photos, newest first.
    async fn month_index(&self) -> Result<Vec<(i32, u32, usize, String)>, CliError> {
        let data = self
            .api
            .get("/photos/timeline/index", Some(json!({"space": self.space})))
            .await?;
        Ok(data
            .get("months")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|month| {
                let (year, number) = parse_month(month.get("month")?.as_str()?)?;
                let count = month.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
                Some((year, number, count, text(month, "first_cursor")))
            })
            .collect())
    }

    async fn years(&self) -> Result<Vec<Node>, CliError> {
        let mut years: Vec<i32> = self.month_index().await?.iter().map(|(year, ..)| *year).collect();
        years.sort_unstable_by(|a, b| b.cmp(a));
        years.dedup();
        Ok(years
            .into_iter()
            .map(|year| Node::dir(&year.to_string(), Dir::Year(year)))
            .collect())
    }

    async fn months(&self, year: i32) -> Result<Vec<Node>, CliError> {
        let index = self.month_index().await?;
        if !index.iter().any(|(y, ..)| *y == year) {
            return Err(not_found());
        }
        Ok(index
            .iter()
            .filter(|(y, ..)| *y == year)
            .map(|(_, month, ..)| Node::dir(&format!("{month:02}"), Dir::Month(year, *month)))
            .collect())
    }

    /// The photos of one month: the timeline read from the month's first cursor until the month ends.
    async fn month(&self, year: i32, month: u32) -> Result<Vec<Node>, CliError> {
        let index = self.month_index().await?;
        let Some((_, _, count, first_cursor)) = index.into_iter().find(|(y, m, ..)| (*y, *m) == (year, month)) else {
            return Err(not_found());
        };
        let prefix = format!("{year:04}-{month:02}");
        let want = count.min(MONTH_LIMIT);
        let mut raw = Vec::new();
        let mut cursor = Some(first_cursor).filter(|cursor| !cursor.is_empty());
        'pages: loop {
            let page = self
                .api
                .get(
                    "/photos/timeline",
                    Some(json!({"cursor": cursor, "limit": PAGE, "space": self.space})),
                )
                .await?;
            for group in page.get("groups").and_then(Value::as_array).into_iter().flatten() {
                let day = text(group, "date");
                if !day.starts_with(&prefix) {
                    if day.as_str() < prefix.as_str() {
                        break 'pages;
                    }
                    continue;
                }
                for asset in group.get("assets").and_then(Value::as_array).into_iter().flatten() {
                    let (name, node) = file_node(asset, true);
                    raw.push((name, text(asset, "id"), node));
                }
            }
            cursor = page
                .get("next_cursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty())
                .map(ToOwned::to_owned);
            if cursor.is_none() || raw.len() >= want {
                break;
            }
        }
        raw.truncate(MONTH_LIMIT);
        Ok(named(raw))
    }

    /// The engine's download response for `asset_id`, for a single inclusive byte range when given.
    pub async fn download(&self, asset_id: &str, range: Option<(u64, u64)>) -> Result<reqwest::Response, CliError> {
        let mut headers = HeaderMap::new();
        if let Some((start, end)) = range
            && let Ok(value) = HeaderValue::from_str(&format!("bytes={start}-{end}"))
        {
            headers.insert(RANGE, value);
        }
        self.api
            .stream_with_headers("GET", &format!("/assets/{asset_id}/download"), None, headers)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::FakeApi;

    fn asset(id: &str, name: &str, size: u64, taken: &str) -> Value {
        json!({
            "id": id, "filename": name, "size_bytes": size, "mime_type": "image/jpeg",
            "sha256": "0123456789abcdef0123", "taken_at": taken,
            "updated_at": "2025-01-01T00:00:00Z", "created_at": "2025-01-01T00:00:00Z"
        })
    }

    fn library(api: &FakeApi, space: Option<&str>) -> Library {
        let client = BentoClient::new(&api.url, None, "test", 5.0).unwrap();
        Library::new(client, space.map(ToOwned::to_owned))
    }

    #[tokio::test]
    async fn photos_are_grouped_by_year_and_month() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/photos/timeline/index",
            vec![
                json!({"months": [
                    {"month": "2024-05", "count": 2, "first_cursor": "c-may"},
                    {"month": "2024-04", "count": 1, "first_cursor": "c-apr"},
                    {"month": "2023-12", "count": 1, "first_cursor": "c-dec"}
                ]})
                .into(),
            ],
        );
        api.on(
            "GET",
            "/photos/timeline",
            vec![
                json!({"groups": [
                    {"date": "2024-05-20", "assets": [asset("a1", "IMG_1.jpg", 10, "2024-05-20T10:00:00Z")]},
                    {"date": "2024-05-02", "assets": [asset("a2", "img_1.JPG", 20, "2024-05-02T10:00:00Z")]},
                    {"date": "2024-04-30", "assets": [asset("a3", "other.jpg", 30, "2024-04-30T10:00:00Z")]}
                ], "next_cursor": "more"})
                .into(),
            ],
        );
        let library = library(&api, Some("spc_1"));
        let years = library.children(&Dir::PhotosRoot).await.unwrap();
        let names: Vec<&str> = years.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["2024", "2023"]);
        let months = library.children(&Dir::Year(2024)).await.unwrap();
        let names: Vec<&str> = months.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["05", "04"]);
        let photos = library.children(&Dir::Month(2024, 5)).await.unwrap();
        let names: Vec<&str> = photos.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["IMG_1.jpg", "img_1 (2).JPG"]);
        assert_eq!(photos[0].modified, date(Some(&json!("2024-05-20T10:00:00Z"))));
        let Kind::File(info) = &photos[1].kind else { panic!() };
        assert_eq!(
            (info.asset_id.as_str(), info.size, info.etag.as_str()),
            ("a2", 20, "\"0123456789abcdef-20\"")
        );
        let timeline = api
            .requests()
            .into_iter()
            .find(|r| r.path == "/api/photos/timeline")
            .unwrap();
        assert_eq!(timeline.param("cursor").as_deref(), Some("c-may"));
        assert_eq!(timeline.param("space").as_deref(), Some("spc_1"));
        // A whole page was enough: the month ended inside it.
        assert_eq!(
            api.requests()
                .iter()
                .filter(|r| r.path == "/api/photos/timeline")
                .count(),
            1
        );
        let item = library
            .stat(&Location::PhotosItem(2024, 5, "IMG_1.jpg".into()))
            .await
            .unwrap();
        assert!(matches!(item.kind, Kind::File(_)));
        for missing in [Location::PhotosYear(1999), Location::PhotosMonth(2024, 7)] {
            assert_eq!(library.stat(&missing).await.unwrap_err().code, "path_not_found");
        }
    }

    #[tokio::test]
    async fn drive_folders_are_walked_by_unique_names_and_cached() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/drive/items",
            vec![FakeApi::func(|request| {
                match request.param("folder_id").as_deref() {
                    None => json!({"items": [
                        {"type": "asset", "id": "a2", "name": "Doc", "updated_at": "2025-01-02T00:00:00Z",
                         "asset": asset("a2", "Doc", 5, "2025-01-02T00:00:00Z")},
                        {"type": "folder", "id": "f1", "name": "Doc", "updated_at": "2025-01-01T00:00:00Z",
                         "folder": {"id": "f1", "created_at": "2025-01-01T00:00:00Z"}},
                        {"type": "folder", "id": "f2", "name": "a/b", "updated_at": "2025-01-01T00:00:00Z",
                         "folder": {"id": "f2", "created_at": "2025-01-01T00:00:00Z"}}
                    ], "next_cursor": null}),
                    Some("f1") => json!({"items": [
                        {"type": "asset", "id": "a9", "name": "café.txt", "updated_at": "2025-01-02T00:00:00Z",
                         "asset": asset("a9", "café.txt", 9, "2025-01-02T00:00:00Z")}
                    ], "next_cursor": null}),
                    _ => json!({"items": [], "next_cursor": null}),
                }
                .into()
            })],
        );
        let library = library(&api, None);
        let root = library.children(&Dir::Files(None)).await.unwrap();
        let names: Vec<&str> = root.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["Doc", "a_b", "Doc (2)"]);
        let file = library
            .stat(&Location::Files(vec!["Doc".into(), "cafe\u{301}.txt".into()]))
            .await
            .unwrap();
        assert_eq!(file.name, "café.txt");
        let asset_node = library.stat(&Location::Files(vec!["Doc (2)".into()])).await.unwrap();
        assert!(matches!(asset_node.kind, Kind::File(_)));
        let missing = library
            .stat(&Location::Files(vec!["Doc (2)".into(), "x".into()]))
            .await
            .unwrap_err();
        assert_eq!(missing.code, "path_not_found");
        let root_reads = api
            .requests()
            .iter()
            .filter(|r| r.path == "/api/drive/items" && r.param("folder_id").is_none())
            .count();
        assert_eq!(root_reads, 1, "the root listing came from the cache");
        assert!(api.requests().iter().all(|r| r.param("space").is_none()));
    }
}
