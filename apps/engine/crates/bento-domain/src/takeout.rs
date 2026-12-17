//! Google Takeout (Google Photos) import rules: sidecar JSON parsing, entry classification, media ↔ sidecar matching
//! and plan building. Pure, no IO. See `docs/design/takeout-import.md` and `docs/api/takeout-import-contract.md`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

/// Takeout cuts sidecar JSON names (including `.json`) to this many characters.
pub const SIDECAR_NAME_LIMIT: usize = 51;
/// Takeout cuts media file names to this many characters.
pub const MEDIA_NAME_LIMIT: usize = 47;
/// Largest sidecar or album metadata JSON the importer reads.
pub const MAX_JSON_BYTES: u64 = 1 << 20;
/// Largest single media entry the importer extracts.
pub const MAX_MEDIA_BYTES: u64 = 20 << 30;
/// Most entries (all sources together) one import may list.
pub const MAX_ENTRIES: usize = 500_000;

const SUPPLEMENTAL: &str = "supplemental-metadata";
// Pre-1970 photos are valid; anything past year 3000 is garbage.
const MAX_ABS_TIMESTAMP_S: i64 = 32_503_680_000;

/// Localized names of the Google Photos folder inside `Takeout/`.
const PHOTOS_ROOT_NAMES: &[&str] = &[
    "Google Photos",
    "Google Fotos",
    "Google Foto",
    "Google Foto's",
    "Google Fotoğraflar",
    "Zdjęcia Google",
    "Google Фото",
    "Google フォト",
    "Google 포토",
    "Google 相册",
    "Google 相簿",
];

/// Year folder templates: `{prefix}YYYY{suffix}`.
const YEAR_FOLDERS: &[(&str, &str)] = &[
    ("Photos from ", ""),
    ("Fotos de ", ""),
    ("Fotos von ", ""),
    ("Photos de ", ""),
    ("Photos de l'année ", ""),
    ("Foto dal ", ""),
    ("Foto del ", ""),
    ("Foto's uit ", ""),
    ("Foton från ", ""),
    ("Fotos fra ", ""),
    ("Bilder fra ", ""),
    ("Valokuvat vuodelta ", ""),
    ("Zdjęcia z ", ""),
    ("Fotky z roku ", ""),
    ("Фото за ", ""),
    ("Фото за ", " г."),
    ("", " fotoğrafları"),
    ("", "年の写真"),
    ("", " 年の写真"),
    ("", "년 사진"),
];

const TRASH_FOLDERS: &[&str] = &[
    "Trash",
    "Bin",
    "Papelera",
    "Papierkorb",
    "Corbeille",
    "Cestino",
    "Prullenbak",
    "Lixeira",
    "Lixo",
    "Papperskorg",
    "Kosz",
    "Корзина",
    "Çöp Kutusu",
    "ゴミ箱",
    "휴지통",
];

const ARCHIVE_FOLDERS: &[&str] = &[
    "Archive",
    "Archivo",
    "Archiv",
    "Archives",
    "Archivio",
    "Archief",
    "Arquivo",
    "Arkiv",
    "Archiwum",
    "Архив",
    "Arşiv",
    "アーカイブ",
    "보관함",
];

/// Album metadata file names (localized exports name it in the export language).
const ALBUM_METADATA_NAMES: &[&str] = &[
    "metadata.json",
    "metadatos.json",
    "Metadaten.json",
    "métadonnées.json",
    "metadati.json",
    "metadados.json",
    "metagegevens.json",
    "metadane.json",
    "метаданные.json",
    "メタデータ.json",
];

/// Takeout JSON files that are neither sidecars nor album metadata.
const IGNORED_JSON_NAMES: &[&str] = &[
    "print-subscriptions.json",
    "shared_album_comments.json",
    "user-generated-memory-titles.json",
];

/// Suffixes Google Photos adds to the stem of an edited copy (`IMG_1-edited.jpg`).
const EDITED_SUFFIXES: &[&str] = &[
    "-edited",
    "-editado",
    "-editada",
    "-bearbeitet",
    "-modifié",
    "-modificato",
    "-bewerkt",
    "-redigerad",
    "-redigert",
    "-redigeret",
    "-muokattu",
    "-edytowane",
    "-upraveno",
    "-изменено",
    "-düzenlendi",
    "-編集済み",
];

const PHOTO_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "heic", "heif", "hif", "webp", "avif", "jxl", "bmp", "tif", "tiff",
    "dng", "raw", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srw", "sr2", "orf", "rw2", "raf", "pef",
];

const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "qt", "3gp", "3g2", "mkv", "avi", "webm", "mts", "m2ts", "ts", "mpg", "mpeg", "wmv", "asf",
    "flv", "mp", "vob",
];

// ---------------------------------------------------------------------------------------------------------------------
// Sidecar and album metadata JSON

/// The fields Bento uses from a media sidecar (`<media>.supplemental-metadata.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TakeoutSidecar {
    /// Original file name of the media.
    pub title: Option<String>,
    /// UTC capture time in epoch milliseconds (`photoTakenTime`). `creationTime` is not used: it is when the file
    /// reached Google, not when it was taken.
    pub taken_ms: Option<i64>,
    /// `(latitude, longitude)` from `geoDataExif`, else `geoData`; `None` for `0, 0` or out of range.
    pub location: Option<(f64, f64)>,
    pub favorited: bool,
    pub trashed: bool,
    pub archived: bool,
}

impl TakeoutSidecar {
    /// Parses sidecar JSON bytes. Missing fields are tolerated; `None` only when the bytes are not a JSON object.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let obj = value.as_object()?;
        let taken_ms = obj.get("photoTakenTime").and_then(timestamp_ms);
        let location = ["geoDataExif", "geoData"]
            .iter()
            .find_map(|key| obj.get(*key).and_then(geo_point));
        Some(Self {
            title: obj.get("title").and_then(non_empty_string),
            taken_ms,
            location,
            favorited: flag(obj, "favorited"),
            trashed: flag(obj, "trashed"),
            archived: flag(obj, "archived"),
        })
    }
}

/// An album folder's `metadata.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutAlbumMetadata {
    pub title: Option<String>,
}

impl TakeoutAlbumMetadata {
    /// Parses `{"title": ...}` or the older `{"albumData": {"title": ...}}`.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let obj = value.as_object()?;
        let title = obj.get("title").and_then(non_empty_string).or_else(|| {
            obj.get("albumData")
                .and_then(|data| data.get("title"))
                .and_then(non_empty_string)
        });
        Some(Self { title })
    }
}

fn non_empty_string(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn timestamp_ms(value: &Value) -> Option<i64> {
    let raw = match value {
        Value::Object(obj) => obj.get("timestamp")?,
        other => other,
    };
    let seconds = match raw {
        Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| number(raw).map(|f| f as i64)),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        _ => None,
    }?;
    (seconds != 0 && seconds.abs() <= MAX_ABS_TIMESTAMP_S).then(|| seconds * 1000)
}

fn geo_point(value: &Value) -> Option<(f64, f64)> {
    let latitude = number(value.get("latitude")?)?;
    let longitude = number(value.get("longitude")?)?;
    let in_range = (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude);
    (in_range && !(latitude == 0.0 && longitude == 0.0)).then_some((latitude, longitude))
}

fn flag(obj: &Map<String, Value>, key: &str) -> bool {
    match obj.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true") || s.trim() == "1",
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Entry paths and classification

/// Normalizes a `/`-separated entry path: drops empty and `.` segments. `None` for `..`, absolute or drive paths, NUL,
/// backslashes, or nothing left.
pub fn safe_entry_path(raw: &str) -> Option<String> {
    if raw.contains('\0') || raw.contains('\\') || raw.starts_with('/') {
        return None;
    }
    let mut segments = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        let bytes = segment.as_bytes();
        if segments.is_empty() && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return None;
        }
        segments.push(segment);
    }
    (!segments.is_empty()).then(|| segments.join("/"))
}

/// Last segment of a `/`-separated path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent_dir(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

/// NFC + lowercase, for comparing names from different file systems and locales.
fn fold(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        text.nfc().collect::<String>().to_lowercase()
    }
}

/// NFC form; ASCII (most names) is already NFC.
fn nfc(text: &str) -> String {
    if text.is_ascii() {
        text.to_string()
    } else {
        text.nfc().collect()
    }
}

/// A name table folded once (names are compared for every entry of an import).
struct Folded(LazyLock<Vec<String>>);

macro_rules! folded {
    ($table:expr) => {
        Folded(LazyLock::new(|| $table.iter().map(|entry| fold(entry)).collect()))
    };
}

static PHOTOS_ROOT_FOLDED: Folded = folded!(PHOTOS_ROOT_NAMES);
static TRASH_FOLDED: Folded = folded!(TRASH_FOLDERS);
static ARCHIVE_FOLDED: Folded = folded!(ARCHIVE_FOLDERS);
static ALBUM_METADATA_FOLDED: Folded = folded!(ALBUM_METADATA_NAMES);
static IGNORED_JSON_FOLDED: Folded = folded!(IGNORED_JSON_NAMES);
static EDITED_SUFFIXES_FOLDED: Folded = folded!(EDITED_SUFFIXES);
static YEAR_FOLDERS_FOLDED: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    YEAR_FOLDERS
        .iter()
        .map(|(prefix, suffix)| (fold(prefix), fold(suffix)))
        .collect()
});

fn in_table(name: &str, table: &Folded) -> bool {
    let folded = fold(name.trim());
    table.0.contains(&folded)
}

/// `(stem, extension)` where the extension includes its dot; a leading dot is not an extension.
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// `IMG(12)` → `("IMG", Some(12))`.
fn split_dup(stem: &str) -> (&str, Option<u32>) {
    if let Some(inner) = stem.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
    {
        let digits = &inner[open + 1..];
        if !digits.is_empty() && digits.len() <= 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
            return (&stem[..open], digits.parse().ok());
        }
    }
    (stem, None)
}

pub fn is_photos_root_name(name: &str) -> bool {
    in_table(name, &PHOTOS_ROOT_FOLDED)
}

/// Splits a path at its Google Photos folder: `("Takeout/Google Fotos", "Photos from 2019/a.jpg")`. The folder is
/// looked for only where Takeout puts it, `Google Fotos/...` or `Takeout/Google Fotos/...`, so a deeper folder with
/// that name (a Drive folder called "Google Photos" in an all-products Takeout) is not taken for it.
pub fn split_photos_root(path: &str) -> Option<(&str, &str)> {
    let (first, rest) = path.split_once('/')?;
    if is_photos_root_name(first) && !rest.is_empty() {
        return Some((first, rest));
    }
    let (second, rest) = rest.split_once('/')?;
    (fold(first) == "takeout" && is_photos_root_name(second) && !rest.is_empty())
        .then(|| (&path[..first.len() + 1 + second.len()], rest))
}

/// The year of a year folder name (`Photos from 2019`, `Fotos de 2019`, ...).
pub fn year_folder(name: &str) -> Option<i32> {
    let name = fold(name.trim());
    YEAR_FOLDERS_FOLDED.iter().find_map(|(prefix, suffix)| {
        let digits = name.strip_prefix(prefix.as_str())?.strip_suffix(suffix.as_str())?;
        if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok().filter(|year| (1800..=2200).contains(year))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoutFolderKind {
    /// Files directly in the Google Photos folder.
    Root,
    Year(i32),
    Trash,
    Archive,
    Album,
}

/// Kind of a first-level folder under the Google Photos folder.
pub fn folder_kind(folder_name: &str) -> TakeoutFolderKind {
    if let Some(year) = year_folder(folder_name) {
        TakeoutFolderKind::Year(year)
    } else if in_table(folder_name, &TRASH_FOLDED) {
        TakeoutFolderKind::Trash
    } else if in_table(folder_name, &ARCHIVE_FOLDED) {
        TakeoutFolderKind::Archive
    } else {
        TakeoutFolderKind::Album
    }
}

/// Kind of the folder holding a path relative to the Google Photos folder (decided by its first-level folder).
pub fn rel_folder_kind(rel_path: &str) -> TakeoutFolderKind {
    dir_kind(parent_dir(rel_path))
}

fn dir_kind(rel_dir: &str) -> TakeoutFolderKind {
    match rel_dir.split('/').next() {
        Some(first) if !first.is_empty() => folder_kind(first),
        _ => TakeoutFolderKind::Root,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoutMediaKind {
    Photo,
    Video,
}

/// Media kind by extension; `None` for anything Bento does not import from a Takeout.
pub fn media_kind(path: &str) -> Option<TakeoutMediaKind> {
    let (_, ext) = split_ext(file_name(path));
    let ext = ext.strip_prefix('.')?.to_ascii_lowercase();
    if PHOTO_EXTENSIONS.contains(&ext.as_str()) {
        Some(TakeoutMediaKind::Photo)
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        Some(TakeoutMediaKind::Video)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoutJsonKind {
    Sidecar,
    AlbumMetadata,
}

/// What a JSON entry is, from its name: an album `metadata.json` (also `metadata(1).json`), a media sidecar, or
/// `None` (not JSON, or a known unrelated Takeout file).
pub fn json_kind(path: &str) -> Option<TakeoutJsonKind> {
    let name = file_name(path);
    let (stem, ext) = split_ext(name);
    if !ext.eq_ignore_ascii_case(".json") {
        return None;
    }
    if in_table(name, &IGNORED_JSON_FOLDED) {
        return None;
    }
    let undup = format!("{}{ext}", split_dup(stem).0);
    if in_table(name, &ALBUM_METADATA_FOLDED) || in_table(&undup, &ALBUM_METADATA_FOLDED) {
        Some(TakeoutJsonKind::AlbumMetadata)
    } else {
        Some(TakeoutJsonKind::Sidecar)
    }
}

/// Whether the caller should read this entry's JSON (up to [`MAX_JSON_BYTES`]) before building the plan.
pub fn needs_json(path: &str) -> bool {
    json_kind(path).is_some()
}

/// The original's name of an edited copy: `IMG_1-edited(1).jpg` → `IMG_1(1).jpg`.
pub fn edited_original(name: &str) -> Option<String> {
    // Every suffix starts with '-'.
    if !name.contains('-') {
        return None;
    }
    let nfc = nfc(name);
    let (stem, ext) = split_ext(&nfc);
    let (core, dup) = split_dup(stem);
    EDITED_SUFFIXES
        .iter()
        .zip(EDITED_SUFFIXES_FOLDED.0.iter())
        .find_map(|(suffix, folded)| {
            let suffix_chars = suffix.chars().count();
            let cut = core.char_indices().rev().nth(suffix_chars - 1)?.0;
            if cut == 0 || fold(&core[cut..]) != *folded {
                return None;
            }
            let original = &core[..cut];
            Some(match dup {
                Some(n) => format!("{original}({n}){ext}"),
                None => format!("{original}{ext}"),
            })
        })
}

// ---------------------------------------------------------------------------------------------------------------------
// Media ↔ sidecar matching

/// A sidecar JSON in the same directory as the media: its file name and its parsed `title`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidecarCandidate<'a> {
    pub name: &'a str,
    pub title: Option<&'a str>,
}

/// Which rule paired a media file with its sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidecarMatchRule {
    /// `<name>.supplemental-metadata.json`, a cut of it, or legacy `<name>.json`.
    Exact,
    /// `IMG(1).jpg` ↔ `IMG.jpg.supplemental-metadata(1).json` / `IMG.jpg(1).json`.
    Duplicate,
    /// The video half of a Live/Motion photo reuses the still's sidecar.
    LivePhoto,
    /// The sidecar name was cut at 51 characters into the media name.
    Truncated,
    /// An edited copy reuses its original's sidecar.
    Edited,
    /// The `title` of an otherwise unmatched sidecar names the media.
    Title,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidecarMatch {
    /// Index into the `sidecars` slice.
    pub sidecar: usize,
    pub rule: SidecarMatchRule,
}

struct ParsedSidecarName {
    /// Folded media names this sidecar may describe (without and with the `.supplemental-*` part stripped).
    bases: Vec<String>,
    dup: Option<u32>,
    /// Long enough that Takeout may have cut the media name.
    truncated: bool,
}

fn parse_sidecar_name(name: &str) -> Option<ParsedSidecarName> {
    let nfc = nfc(name);
    let (stem, ext) = split_ext(&nfc);
    if !ext.eq_ignore_ascii_case(".json") {
        return None;
    }
    let (rest, dup) = split_dup(stem);
    let truncated = rest.chars().count() + ext.len() >= SIDECAR_NAME_LIMIT;
    let mut bases = Vec::new();
    if let Some(dot) = rest.rfind('.') {
        let tail = rest[dot + 1..].to_ascii_lowercase();
        if SUPPLEMENTAL.starts_with(&tail) && dot > 0 {
            bases.push(fold(&rest[..dot]));
        }
    }
    bases.push(fold(rest));
    bases.retain(|base| !base.is_empty());
    (!bases.is_empty()).then_some(ParsedSidecarName { bases, dup, truncated })
}

struct MediaName {
    folded: String,
    /// Folded name without its `(n)` and that `n`.
    undup: Option<(String, u32)>,
    /// Folded stem without `(n)`.
    stem: String,
    ext: String,
    video: bool,
}

impl MediaName {
    fn new(name: &str) -> Self {
        let folded = fold(name);
        let (stem, ext) = split_ext(&folded);
        let (core, dup) = split_dup(stem);
        Self {
            undup: dup.map(|n| (format!("{core}{ext}"), n)),
            stem: core.to_string(),
            ext: ext.to_string(),
            video: media_kind(name) == Some(TakeoutMediaKind::Video),
            folded,
        }
    }
}

/// Lookup tables over one directory's sidecar names, so every rule is a hash lookup (a directory can hold tens of
/// thousands of files).
struct Matcher<'a> {
    /// `(base, dup)` → first sidecar with it.
    exact: HashMap<(&'a str, Option<u32>), usize>,
    /// `(base, dup)` → first sidecar with it, for sidecars whose name may be cut.
    cut: HashMap<(&'a str, Option<u32>), usize>,
    /// Distinct byte lengths of the `cut` bases, longest first.
    cut_lens: Vec<usize>,
    /// `(photo stem, dup)` → first sidecar of a still with that stem (`img_1` for `img_1.heic`).
    stills: HashMap<(&'a str, Option<u32>), usize>,
}

impl<'a> Matcher<'a> {
    fn new(sidecars: &'a [Option<ParsedSidecarName>]) -> Self {
        let mut exact = HashMap::new();
        let mut cut = HashMap::new();
        let mut stills = HashMap::new();
        for (index, sidecar) in sidecars.iter().enumerate() {
            let Some(sidecar) = sidecar else { continue };
            for base in &sidecar.bases {
                exact.entry((base.as_str(), sidecar.dup)).or_insert(index);
                if sidecar.truncated {
                    cut.entry((base.as_str(), sidecar.dup)).or_insert(index);
                }
                if media_kind(base) == Some(TakeoutMediaKind::Photo) {
                    stills.entry((split_ext(base).0, sidecar.dup)).or_insert(index);
                }
            }
        }
        let mut cut_lens: Vec<usize> = cut.keys().map(|(base, _)| base.len()).collect();
        cut_lens.sort_unstable_by(|a, b| b.cmp(a));
        cut_lens.dedup();
        Self {
            exact,
            cut,
            cut_lens,
            stills,
        }
    }

    fn exact(&self, name: &str, dup: Option<u32>) -> Option<usize> {
        self.exact.get(&(name, dup)).copied()
    }

    /// The sidecar with the longest cut name that `name` starts with (the first such sidecar on a tie).
    fn prefix(&self, name: &str, dup: Option<u32>) -> Option<usize> {
        self.cut_lens
            .iter()
            .filter(|len| **len < name.len() && name.is_char_boundary(**len))
            .find_map(|len| self.cut.get(&(&name[..*len], dup)).copied())
    }

    /// A video without its own sidecar takes the one of the still with the same stem: `IMG_1.MOV` ↔
    /// `IMG_1.HEIC.supplemental-metadata.json`, `PXL_1.MP` ↔ `PXL_1.MP.jpg.json`.
    fn live_photo(&self, media: &MediaName) -> Option<usize> {
        let dup = media.undup.as_ref().map(|(_, n)| *n);
        let undup_name = media
            .undup
            .as_ref()
            .map_or(media.folded.as_str(), |(name, _)| name.as_str());
        let by_stem = self.stills.get(&(media.stem.as_str(), dup)).copied();
        let by_name = self.stills.get(&(undup_name, dup)).copied();
        by_stem.into_iter().chain(by_name).min()
    }

    fn direct(&self, media: &MediaName) -> Option<SidecarMatch> {
        let found = |sidecar: Option<usize>, rule| sidecar.map(|sidecar| SidecarMatch { sidecar, rule });
        found(self.exact(&media.folded, None), SidecarMatchRule::Exact)
            .or_else(|| {
                let (name, n) = media.undup.as_ref()?;
                found(self.exact(name, Some(*n)), SidecarMatchRule::Duplicate)
            })
            .or_else(|| {
                media
                    .video
                    .then(|| found(self.live_photo(media), SidecarMatchRule::LivePhoto))
                    .flatten()
            })
            .or_else(|| {
                let (name, n) = media.undup.as_ref()?;
                found(self.prefix(name, Some(*n)), SidecarMatchRule::Duplicate)
            })
            .or_else(|| found(self.prefix(&media.folded, None), SidecarMatchRule::Truncated))
    }
}

/// Sidecar `title`s of one directory, for the last matching rule. Each sidecar is handed out once.
struct TitleIndex {
    /// Folded title → sidecars with it, in order; the used ones are dropped from the front lazily.
    by_title: HashMap<String, VecDeque<usize>>,
    /// `(folded title stem, folded extension, sidecar)`, sorted, for media whose name Takeout cut.
    stems: Vec<(String, String, usize)>,
    used: HashSet<usize>,
}

impl TitleIndex {
    fn new(titles: Vec<Option<String>>, used: HashSet<usize>) -> Self {
        let mut by_title: HashMap<String, VecDeque<usize>> = HashMap::new();
        let mut stems = Vec::new();
        for (index, title) in titles.into_iter().enumerate() {
            let Some(title) = title else { continue };
            let (stem, ext) = split_ext(&title);
            stems.push((stem.to_string(), ext.to_string(), index));
            by_title.entry(title).or_default().push_back(index);
        }
        stems.sort_unstable();
        Self { by_title, stems, used }
    }

    fn first_unused(&mut self, title: &str) -> Option<usize> {
        let queue = self.by_title.get_mut(title)?;
        while queue.front().is_some_and(|index| self.used.contains(index)) {
            queue.pop_front();
        }
        queue.front().copied()
    }

    /// The first unused sidecar whose title is the media name (with or without its `(n)`), or, for a name Takeout may
    /// have cut, a longer name with the same start and extension. Marked used.
    fn take(&mut self, media: &MediaName) -> Option<usize> {
        let mut best = self.first_unused(&media.folded);
        if let Some((name, _)) = &media.undup {
            best = best.into_iter().chain(self.first_unused(name)).min();
        }
        if cut_media_name(media) {
            let start = self
                .stems
                .partition_point(|(stem, _, _)| stem.as_str() < media.stem.as_str());
            let cut = self.stems[start..]
                .iter()
                .take_while(|(stem, _, _)| stem.starts_with(media.stem.as_str()))
                .filter(|(stem, ext, index)| {
                    stem.len() > media.stem.len() && *ext == media.ext && !self.used.contains(index)
                })
                .map(|(_, _, index)| *index)
                .min();
            best = best.into_iter().chain(cut).min();
        }
        if let Some(index) = best {
            self.used.insert(index);
        }
        best
    }
}

/// Pairs each media file of one directory with a sidecar of the same directory (index into `sidecars`), trying in
/// order: exact/cut `.supplemental-metadata` or legacy name, the `(n)` rule, the Live/Motion photo video rule, names
/// cut at 51 characters, the edited-copy rule, and the `title` of still unmatched sidecars. Several media may share a
/// sidecar (edited copies, live photo videos).
pub fn match_sidecars(media: &[&str], sidecars: &[SidecarCandidate<'_>]) -> Vec<Option<SidecarMatch>> {
    let parsed: Vec<Option<ParsedSidecarName>> = sidecars.iter().map(|c| parse_sidecar_name(c.name)).collect();
    let matcher = Matcher::new(&parsed);
    let names: Vec<MediaName> = media.iter().map(|name| MediaName::new(name)).collect();
    let originals: Vec<Option<String>> = media.iter().map(|name| edited_original(name)).collect();

    let mut matches: Vec<Option<SidecarMatch>> = names
        .iter()
        .zip(&originals)
        .map(|(name, original)| {
            matcher.direct(name).or_else(|| {
                let found = matcher.direct(&MediaName::new(original.as_deref()?))?;
                Some(SidecarMatch {
                    rule: SidecarMatchRule::Edited,
                    ..found
                })
            })
        })
        .collect();
    let used: HashSet<usize> = matches.iter().flatten().map(|m| m.sidecar).collect();
    let titles = sidecars.iter().map(|c| c.title.map(fold)).collect();
    let mut titles = TitleIndex::new(titles, used);
    for (index, name) in names.iter().enumerate() {
        if matches[index].is_some() {
            continue;
        }
        if let Some(sidecar) = titles.take(name) {
            matches[index] = Some(SidecarMatch {
                sidecar,
                rule: SidecarMatchRule::Title,
            });
        }
    }

    // Edited copies whose original only matched through its title.
    let mut by_name: HashMap<&str, usize> = HashMap::with_capacity(names.len());
    for (index, name) in names.iter().enumerate() {
        by_name.entry(name.folded.as_str()).or_insert(index);
    }
    for index in 0..media.len() {
        if matches[index].is_some() {
            continue;
        }
        let Some(original) = originals[index].as_deref().map(fold) else {
            continue;
        };
        if let Some(found) = by_name.get(original.as_str()).and_then(|k| matches[*k]) {
            matches[index] = Some(SidecarMatch {
                rule: SidecarMatchRule::Edited,
                ..found
            });
        }
    }
    matches
}

/// Whether Takeout may have cut this media name at [`MEDIA_NAME_LIMIT`] characters (the title keeps the full name).
fn cut_media_name(media: &MediaName) -> bool {
    media.folded.chars().count() + 4 >= MEDIA_NAME_LIMIT && media.undup.is_none()
}

// ---------------------------------------------------------------------------------------------------------------------
// Plan

/// Addresses an entry: the source's position in the import's `sources` and the `/`-separated path inside it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryKey {
    pub source_index: usize,
    pub path: String,
}

impl EntryKey {
    pub fn new(source_index: usize, path: impl Into<String>) -> Self {
        Self {
            source_index,
            path: path.into(),
        }
    }
}

/// A file entry as listed from a zip or a folder (directories are not listed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutEntryInfo {
    pub source_index: usize,
    pub path: String,
    pub size_bytes: u64,
}

/// One media file to import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoutPlanItem {
    pub source_index: usize,
    /// Path inside the source (normalized by [`safe_entry_path`]).
    pub path: String,
    /// Path relative to the Google Photos folder (`Photos from 2019/IMG_1.jpg`), for progress and errors.
    pub rel_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub kind: TakeoutMediaKind,
    /// The matched sidecar (may live in another source).
    pub sidecar: Option<EntryKey>,
    pub match_rule: Option<SidecarMatchRule>,
    pub title: Option<String>,
    pub taken_ms: Option<i64>,
    /// `(latitude, longitude)`.
    pub location: Option<(f64, f64)>,
    pub favorited: bool,
    /// Archived in Google Photos (sidecar flag or the archive folder); imported like any other item.
    pub archived: bool,
    pub edited_copy: bool,
    /// Albums, in folder order. Empty for files only found in year/archive folders.
    pub albums: Vec<TakeoutAlbumRef>,
}

/// An album folder of the Takeout. Google names folders of albums with the same title `Trip` and `Trip(1)`, so the
/// folder, not the title, tells albums apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TakeoutAlbumRef {
    /// The first-level folder name under the Google Photos folder (stable id of the album within the import).
    pub key: String,
    /// `metadata.json`'s title, else the folder name.
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutAlbumCount {
    /// [`TakeoutAlbumRef::key`].
    pub key: String,
    pub title: String,
    pub items: u64,
}

/// The counts of `POST /api/imports/takeout/preview` (the caller adds `sources`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutPreview {
    pub photos: u64,
    pub videos: u64,
    pub total_bytes: u64,
    pub albums: Vec<TakeoutAlbumCount>,
    pub favorites: u64,
    pub with_location: u64,
    pub without_sidecar: u64,
    pub edited_copies: u64,
    pub skipped_trash: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TakeoutPlan {
    pub items: Vec<TakeoutPlanItem>,
    pub preview: TakeoutPreview,
    /// `false` when no source holds a Google Photos folder (`not_a_takeout`).
    pub has_photos_root: bool,
    /// Entries skipped because their path is unsafe (see [`safe_entry_path`]).
    pub rejected_paths: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootMode {
    /// Paths carry the root folder (`Takeout/Google Fotos/...`, or `Google Fotos/...` for a `Takeout` folder).
    Nested,
    /// The source is the Google Photos folder itself.
    Whole,
}

/// Whether a source with no Google Photos folder in its paths is that folder itself.
fn looks_like_photos_root<'a>(paths: impl IntoIterator<Item = &'a str>) -> bool {
    paths.into_iter().any(|path| {
        let Some((first, rest)) = path.split_once('/') else {
            return false;
        };
        year_folder(first).is_some()
            || (!rest.contains('/')
                && (json_kind(rest) == Some(TakeoutJsonKind::AlbumMetadata) || rest.contains(".supplemental-")))
    })
}

fn root_modes(entries: &[(usize, String, u64)]) -> HashMap<usize, RootMode> {
    let mut by_source: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
    for (source, path, _) in entries {
        by_source.entry(*source).or_default().push(path);
    }
    let mut modes = HashMap::new();
    for (source, paths) in by_source {
        if paths.iter().any(|path| split_photos_root(path).is_some()) {
            modes.insert(source, RootMode::Nested);
        } else if looks_like_photos_root(paths.iter().copied()) {
            modes.insert(source, RootMode::Whole);
        }
    }
    modes
}

fn rel_path(modes: &HashMap<usize, RootMode>, source: usize, path: &str) -> Option<String> {
    match modes.get(&source) {
        Some(RootMode::Whole) => Some(path.to_string()),
        _ => split_photos_root(path).map(|(_, rel)| rel.to_string()),
    }
}

#[derive(Default)]
struct DirGroup<'a> {
    /// `(entry index, rel path)`.
    media: Vec<(usize, String)>,
    sidecars: Vec<(EntryKey, &'a TakeoutSidecar)>,
}

/// The album of a directory (relative to the Google Photos folder), from its first-level folder.
fn dir_album(rel_dir: &str, albums: &HashMap<String, &TakeoutAlbumMetadata>) -> Option<TakeoutAlbumRef> {
    let folder = rel_dir.split('/').next().filter(|folder| !folder.is_empty())?;
    if folder_kind(folder) != TakeoutFolderKind::Album {
        return None;
    }
    let title = albums.get(folder).and_then(|meta| meta.title.clone());
    Some(TakeoutAlbumRef {
        key: folder.to_string(),
        title: title.unwrap_or_else(|| folder.trim().to_string()),
    })
}

type MergeKey = (String, u64, Option<i64>);

/// Builds the import plan. `sidecars` and `album_meta` hold the parsed JSON entries (see [`needs_json`] and
/// [`json_kind`]) keyed by their own entry; they are matched to media by path inside the Google Photos folder, so a
/// sidecar may come from another source than its media. A file found both in a year folder and in albums (same name,
/// size and sidecar time) becomes one item carrying every album. Trash folder files and `trashed` items are skipped.
/// Items come in source order, then in the order the source listed them (a zip's central directory), so an import
/// reads each zip front to back; an item found in several folders sits where its year/archive copy is listed.
pub fn build_plan(
    entries: &[TakeoutEntryInfo],
    sidecars: &HashMap<EntryKey, TakeoutSidecar>,
    album_meta: &HashMap<EntryKey, TakeoutAlbumMetadata>,
) -> TakeoutPlan {
    let mut plan = TakeoutPlan::default();
    let mut safe: Vec<(usize, String, u64)> = Vec::with_capacity(entries.len());
    for entry in entries {
        match safe_entry_path(&entry.path) {
            Some(path) => safe.push((entry.source_index, path, entry.size_bytes)),
            None => plan.rejected_paths += 1,
        }
    }
    let modes = root_modes(&safe);
    plan.has_photos_root = !modes.is_empty();
    let mut dirs: BTreeMap<String, DirGroup> = BTreeMap::new();
    let mut seen_media: HashSet<String> = HashSet::new();
    for (index, (source, path, _)) in safe.iter().enumerate() {
        if media_kind(path).is_none() {
            continue;
        }
        let Some(rel) = rel_path(&modes, *source, path) else {
            continue;
        };
        if seen_media.insert(rel.clone()) {
            dirs.entry(parent_dir(&rel).to_string())
                .or_default()
                .media
                .push((index, rel));
        }
    }
    let mut sidecar_keys: Vec<&EntryKey> = sidecars.keys().collect();
    sidecar_keys.sort();
    let mut seen_sidecars: HashSet<String> = HashSet::new();
    for key in sidecar_keys {
        let Some(rel) = safe_entry_path(&key.path).and_then(|path| rel_path(&modes, key.source_index, &path)) else {
            continue;
        };
        if seen_sidecars.insert(rel.clone())
            && let Some(group) = dirs.get_mut(parent_dir(&rel))
        {
            group.sidecars.push((key.clone(), &sidecars[key]));
        }
    }
    for group in dirs.values_mut() {
        group.media.sort_by(|a, b| a.1.cmp(&b.1));
    }
    let mut albums: HashMap<String, &TakeoutAlbumMetadata> = HashMap::new();
    let mut album_keys: Vec<&EntryKey> = album_meta.keys().collect();
    album_keys.sort();
    for key in album_keys {
        if let Some(rel) = safe_entry_path(&key.path).and_then(|path| rel_path(&modes, key.source_index, &path)) {
            albums.entry(parent_dir(&rel).to_string()).or_insert(&album_meta[key]);
        }
    }

    // Entry index (into `safe`) of each item, to order the items at the end.
    let mut item_entries: Vec<usize> = Vec::new();
    let mut merged: HashMap<MergeKey, usize> = HashMap::new();
    let mut trashed: HashSet<MergeKey> = HashSet::new();
    // Year/archive/root folders first, so the canonical copy leads and album copies merge into it.
    let is_album = |dir: &&String| dir_kind(dir) == TakeoutFolderKind::Album;
    let ordered = dirs
        .iter()
        .filter(|(dir, _)| !is_album(dir))
        .chain(dirs.iter().filter(|(dir, _)| is_album(dir)));
    for (dir, group) in ordered {
        let in_trash = dir_kind(dir) == TakeoutFolderKind::Trash;
        let in_archive = dir_kind(dir) == TakeoutFolderKind::Archive;
        let album = dir_album(dir, &albums);
        let names: Vec<&str> = group.media.iter().map(|(_, rel)| file_name(rel)).collect();
        let candidates: Vec<SidecarCandidate> = group
            .sidecars
            .iter()
            .map(|(key, sidecar)| SidecarCandidate {
                name: file_name(&key.path),
                title: sidecar.title.as_deref(),
            })
            .collect();
        let matches = match_sidecars(&names, &candidates);
        for ((index, rel), found) in group.media.iter().zip(matches) {
            let (source, path, size) = &safe[*index];
            let name = file_name(rel);
            let matched = found.map(|m| &group.sidecars[m.sidecar]);
            let sidecar = matched.map(|(_, sidecar)| *sidecar);
            let key: MergeKey = (fold(name), *size, sidecar.and_then(|s| s.taken_ms));
            if in_trash || sidecar.is_some_and(|s| s.trashed) {
                if trashed.insert(key) {
                    plan.preview.skipped_trash += 1;
                }
                continue;
            }
            if let Some(&existing) = merged.get(&key) {
                let item: &mut TakeoutPlanItem = &mut plan.items[existing];
                if let Some(album) = &album
                    && !item.albums.contains(album)
                {
                    item.albums.push(album.clone());
                }
                if let Some(sidecar) = sidecar {
                    item.favorited |= sidecar.favorited;
                    item.archived |= sidecar.archived;
                    item.location = item.location.or(sidecar.location);
                    if item.sidecar.is_none() {
                        item.sidecar = matched.map(|(key, _)| key.clone());
                        item.match_rule = found.map(|m| m.rule);
                        item.title = sidecar.title.clone();
                    }
                }
                item.archived |= in_archive;
                continue;
            }
            merged.insert(key, plan.items.len());
            item_entries.push(*index);
            plan.items.push(TakeoutPlanItem {
                source_index: *source,
                path: path.clone(),
                rel_path: rel.clone(),
                file_name: name.to_string(),
                size_bytes: *size,
                kind: media_kind(name).unwrap_or(TakeoutMediaKind::Photo),
                sidecar: matched.map(|(key, _)| key.clone()),
                match_rule: found.map(|m| m.rule),
                title: sidecar.and_then(|s| s.title.clone()),
                taken_ms: sidecar.and_then(|s| s.taken_ms),
                location: sidecar.and_then(|s| s.location),
                favorited: sidecar.is_some_and(|s| s.favorited),
                archived: in_archive || sidecar.is_some_and(|s| s.archived),
                edited_copy: edited_original(name).is_some(),
                albums: album.iter().cloned().collect(),
            });
        }
    }
    let mut ordered: Vec<(usize, TakeoutPlanItem)> = item_entries.into_iter().zip(plan.items).collect();
    ordered.sort_by_key(|(entry, item)| (item.source_index, *entry));
    plan.items = ordered.into_iter().map(|(_, item)| item).collect();
    let skipped_trash = plan.preview.skipped_trash;
    plan.preview = preview(&plan.items);
    plan.preview.skipped_trash = skipped_trash;
    plan
}

/// Preview counts of plan items (`skipped_trash` is left at 0).
pub fn preview(items: &[TakeoutPlanItem]) -> TakeoutPreview {
    let mut preview = TakeoutPreview::default();
    let mut albums: HashMap<&TakeoutAlbumRef, u64> = HashMap::new();
    for item in items {
        match item.kind {
            TakeoutMediaKind::Photo => preview.photos += 1,
            TakeoutMediaKind::Video => preview.videos += 1,
        }
        preview.total_bytes += item.size_bytes;
        preview.favorites += u64::from(item.favorited);
        preview.with_location += u64::from(item.location.is_some());
        preview.without_sidecar += u64::from(item.sidecar.is_none());
        preview.edited_copies += u64::from(item.edited_copy);
        for album in &item.albums {
            *albums.entry(album).or_default() += 1;
        }
    }
    preview.albums = albums
        .into_iter()
        .map(|(album, items)| TakeoutAlbumCount {
            key: album.key.clone(),
            title: album.title.clone(),
            items,
        })
        .collect();
    preview
        .albums
        .sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.key.cmp(&b.key)));
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "Takeout/Google Fotos";

    fn sidecar_json(title: &str, ts: &str, extra: &str) -> Vec<u8> {
        format!(r#"{{"title": "{title}", "photoTakenTime": {{"timestamp": "{ts}", "formatted": "x"}}{extra}}}"#)
            .into_bytes()
    }

    #[test]
    fn parses_sidecar_fields() {
        let json = br#"{
            "title": "IMG_1.jpg",
            "creationTime": {"timestamp": "1600000000"},
            "photoTakenTime": {"timestamp": "1562235072", "formatted": "4 jul 2019"},
            "geoData": {"latitude": 1.5, "longitude": 2.5, "altitude": 0.0},
            "geoDataExif": {"latitude": 10.25, "longitude": -75.5, "altitude": 3.0},
            "favorited": true,
            "archived": "true"
        }"#;
        let sidecar = TakeoutSidecar::parse(json).unwrap();
        assert_eq!(sidecar.title.as_deref(), Some("IMG_1.jpg"));
        assert_eq!(sidecar.taken_ms, Some(1_562_235_072_000));
        assert_eq!(sidecar.location, Some((10.25, -75.5)));
        assert!(sidecar.favorited && sidecar.archived && !sidecar.trashed);
    }

    #[test]
    fn sidecar_fallbacks_and_tolerance() {
        type Case<'a> = (&'a [u8], Option<i64>, Option<(f64, f64)>);
        let cases: &[Case] = &[
            // `creationTime` is the upload to Google, not the capture: never used.
            (br#"{"creationTime": {"timestamp": "1600000000"}}"#, None, None),
            (
                br#"{"photoTakenTime": {"timestamp": 1562235072}}"#,
                Some(1_562_235_072_000),
                None,
            ),
            (
                br#"{"photoTakenTime": {"timestamp": "-86400"}}"#,
                Some(-86_400_000),
                None,
            ),
            (br#"{"photoTakenTime": {"timestamp": "0"}}"#, None, None),
            (br#"{"photoTakenTime": {"timestamp": "soon"}}"#, None, None),
            (
                br#"{"geoDataExif": {"latitude": 0.0, "longitude": 0.0}, "geoData": {"latitude": 4, "longitude": 5}}"#,
                None,
                Some((4.0, 5.0)),
            ),
            (br#"{"geoData": {"latitude": 0.0, "longitude": 0.0}}"#, None, None),
            (br#"{"geoData": {"latitude": 91.0, "longitude": 5.0}}"#, None, None),
            (
                br#"{"geoData": {"latitude": "6.2", "longitude": "-75.6"}}"#,
                None,
                Some((6.2, -75.6)),
            ),
            (br#"{"geoData": {"latitude": 6.2}}"#, None, None),
            (br#"{}"#, None, None),
        ];
        for (json, taken, location) in cases {
            let sidecar = TakeoutSidecar::parse(json).unwrap();
            assert_eq!(sidecar.taken_ms, *taken, "{}", String::from_utf8_lossy(json));
            assert_eq!(sidecar.location, *location, "{}", String::from_utf8_lossy(json));
        }
        assert!(TakeoutSidecar::parse(b"[1, 2]").is_none());
        assert!(TakeoutSidecar::parse(b"not json").is_none());
        let flags = TakeoutSidecar::parse(br#"{"favorited": "1", "trashed": 1, "title": "  "}"#).unwrap();
        assert!(flags.favorited && flags.trashed);
        assert_eq!(flags.title, None);
    }

    #[test]
    fn parses_album_metadata() {
        let new = TakeoutAlbumMetadata::parse(br#"{"title": "Vacaciones en Cartagena", "description": ""}"#);
        assert_eq!(new.unwrap().title.as_deref(), Some("Vacaciones en Cartagena"));
        let old = TakeoutAlbumMetadata::parse(br#"{"albumData": {"title": "Boda", "date": {}}}"#);
        assert_eq!(old.unwrap().title.as_deref(), Some("Boda"));
        assert_eq!(TakeoutAlbumMetadata::parse(b"{}").unwrap().title, None);
        assert!(TakeoutAlbumMetadata::parse(b"\"x\"").is_none());
    }

    #[test]
    fn safe_entry_paths() {
        let cases = [
            ("Takeout/Google Fotos/a.jpg", Some("Takeout/Google Fotos/a.jpg")),
            ("./Takeout//Google Fotos/./a.jpg", Some("Takeout/Google Fotos/a.jpg")),
            ("Takeout/Google Fotos/", Some("Takeout/Google Fotos")),
            ("Takeout/../etc/passwd", None),
            ("..", None),
            ("/etc/passwd", None),
            ("C:/Windows/x.jpg", None),
            ("Takeout\\Google Fotos\\a.jpg", None),
            ("a\0b.jpg", None),
            ("", None),
            ("./", None),
            ("a..b/c...jpg", Some("a..b/c...jpg")),
        ];
        for (raw, expected) in cases {
            assert_eq!(safe_entry_path(raw).as_deref(), expected, "{raw:?}");
        }
    }

    #[test]
    fn finds_photos_root() {
        assert_eq!(
            split_photos_root("Takeout/Google Fotos/Photos from 2019/a.jpg"),
            Some(("Takeout/Google Fotos", "Photos from 2019/a.jpg"))
        );
        assert_eq!(
            split_photos_root("Google Photos/a.jpg"),
            Some(("Google Photos", "a.jpg"))
        );
        assert_eq!(
            split_photos_root("Takeout/google foto's/x/a.jpg"),
            Some(("Takeout/google foto's", "x/a.jpg"))
        );
        assert_eq!(
            split_photos_root("TAKEOUT/Google Photos/a.jpg"),
            Some(("TAKEOUT/Google Photos", "a.jpg"))
        );
        assert_eq!(split_photos_root("Takeout/Google Fotos"), None);
        assert_eq!(split_photos_root("Google Fotos"), None);
        assert_eq!(split_photos_root("Takeout/Drive/a.jpg"), None);
        // Only where Takeout puts the folder: a Drive folder named "Google Photos" is not it.
        assert_eq!(split_photos_root("Takeout/Drive/Google Photos/a.jpg"), None);
        assert_eq!(split_photos_root("Drive/Google Photos/a.jpg"), None);
        assert_eq!(split_photos_root("Takeout/Drive/Fotos/Google Fotos/x/a.jpg"), None);
        assert_eq!(split_photos_root("backup/Takeout/Google Fotos/a.jpg"), None);
        for name in [
            "Google Photos",
            "Google Fotos",
            "Google Foto",
            "Google Foto's",
            "Google フォト",
            "Zdjęcia Google",
        ] {
            assert!(is_photos_root_name(name), "{name}");
        }
    }

    #[test]
    fn classifies_folders() {
        let cases = [
            ("Photos from 2019", TakeoutFolderKind::Year(2019)),
            ("Fotos de 2019", TakeoutFolderKind::Year(2019)),
            ("Fotos von 2008", TakeoutFolderKind::Year(2008)),
            ("Photos de 2020", TakeoutFolderKind::Year(2020)),
            ("Foto dal 2021", TakeoutFolderKind::Year(2021)),
            ("Foto's uit 2022", TakeoutFolderKind::Year(2022)),
            ("photos FROM 1999", TakeoutFolderKind::Year(1999)),
            ("2015年の写真", TakeoutFolderKind::Year(2015)),
            ("Photos from 20199", TakeoutFolderKind::Album),
            ("Photos from 1066", TakeoutFolderKind::Album),
            ("Vacaciones 2019", TakeoutFolderKind::Album),
            ("Fotos de Cartagena", TakeoutFolderKind::Album),
            ("Trash", TakeoutFolderKind::Trash),
            ("Papelera", TakeoutFolderKind::Trash),
            ("Papierkorb", TakeoutFolderKind::Trash),
            ("Corbeille", TakeoutFolderKind::Trash),
            ("Cestino", TakeoutFolderKind::Trash),
            ("Prullenbak", TakeoutFolderKind::Trash),
            ("Lixeira", TakeoutFolderKind::Trash),
            ("Archive", TakeoutFolderKind::Archive),
            ("Archivo", TakeoutFolderKind::Archive),
            ("Archiv", TakeoutFolderKind::Archive),
            ("Untitled(1)", TakeoutFolderKind::Album),
        ];
        for (name, kind) in cases {
            assert_eq!(folder_kind(name), kind, "{name}");
        }
        assert_eq!(rel_folder_kind("a.jpg"), TakeoutFolderKind::Root);
        assert_eq!(rel_folder_kind("Papelera/a.jpg"), TakeoutFolderKind::Trash);
        assert_eq!(rel_folder_kind("Boda/sub/a.jpg"), TakeoutFolderKind::Album);
    }

    #[test]
    fn classifies_entries() {
        use TakeoutMediaKind::*;
        let media = [
            ("a/IMG_1.JPG", Some(Photo)),
            ("IMG_1.heic", Some(Photo)),
            ("x.DNG", Some(Photo)),
            ("PXL_1.MP.jpg", Some(Photo)),
            ("PXL_1.MP", Some(Video)),
            ("IMG_1.MOV", Some(Video)),
            ("clip.mts", Some(Video)),
            ("IMG_1.jpg.json", None),
            ("notes.txt", None),
            ("noext", None),
            (".jpg", None),
        ];
        for (path, kind) in media {
            assert_eq!(media_kind(path), kind, "{path}");
        }
        let json = [
            (
                "Takeout/Google Fotos/Boda/metadata.json",
                Some(TakeoutJsonKind::AlbumMetadata),
            ),
            ("Boda/metadatos.json", Some(TakeoutJsonKind::AlbumMetadata)),
            ("Boda/Metadaten.json", Some(TakeoutJsonKind::AlbumMetadata)),
            ("Boda/metadata(1).json", Some(TakeoutJsonKind::AlbumMetadata)),
            (
                "Boda/IMG_1.jpg.supplemental-metadata.json",
                Some(TakeoutJsonKind::Sidecar),
            ),
            ("Boda/metadata.jpg.json", Some(TakeoutJsonKind::Sidecar)),
            ("Boda/IMG_1.JSON", Some(TakeoutJsonKind::Sidecar)),
            ("Google Fotos/print-subscriptions.json", None),
            ("Google Fotos/shared_album_comments.json", None),
            ("Boda/IMG_1.jpg", None),
        ];
        for (path, kind) in json {
            assert_eq!(json_kind(path), kind, "{path}");
            assert_eq!(needs_json(path), kind.is_some(), "{path}");
        }
    }

    #[test]
    fn edited_originals() {
        let cases = [
            ("IMG_1-edited.jpg", Some("IMG_1.jpg")),
            ("IMG_1-EDITED.JPG", Some("IMG_1.JPG")),
            ("IMG_1-editado.jpg", Some("IMG_1.jpg")),
            ("IMG_1-bearbeitet.jpg", Some("IMG_1.jpg")),
            ("IMG_1-modifié.jpg", Some("IMG_1.jpg")),
            ("IMG_1-modifie\u{301}.jpg", Some("IMG_1.jpg")),
            ("IMG_1-modificato.jpg", Some("IMG_1.jpg")),
            ("IMG_1-bewerkt.jpg", Some("IMG_1.jpg")),
            ("IMG_1-edited(1).jpg", Some("IMG_1(1).jpg")),
            ("PXL_2.PORTRAIT-modifié.jpg", Some("PXL_2.PORTRAIT.jpg")),
            ("-edited.jpg", None),
            ("IMG_1.jpg", None),
            ("edited.jpg", None),
        ];
        for (name, expected) in cases {
            assert_eq!(edited_original(name).as_deref(), expected, "{name}");
        }
    }

    fn matched(media: &[&str], jsons: &[&str]) -> Vec<Option<(String, SidecarMatchRule)>> {
        let candidates: Vec<SidecarCandidate> = jsons
            .iter()
            .map(|name| SidecarCandidate { name, title: None })
            .collect();
        match_sidecars(media, &candidates)
            .into_iter()
            .map(|m| m.map(|m| (jsons[m.sidecar].to_string(), m.rule)))
            .collect()
    }

    #[test]
    fn matches_media_to_sidecars() {
        use SidecarMatchRule::*;
        // (media, sidecars in the directory, expected sidecar and rule)
        type Case<'a> = (&'a str, &'a [&'a str], Option<(&'a str, SidecarMatchRule)>);
        let cases: &[Case] = &[
            (
                "IMG_1.jpg",
                &["IMG_1.jpg.supplemental-metadata.json"],
                Some(("IMG_1.jpg.supplemental-metadata.json", Exact)),
            ),
            ("IMG_1.jpg", &["IMG_1.jpg.json"], Some(("IMG_1.jpg.json", Exact))),
            ("IMG_1.JPG", &["img_1.jpg.json"], Some(("img_1.jpg.json", Exact))),
            (
                "PXL_20190704_222222123.MP.jpg",
                &["PXL_20190704_222222123.MP.jpg.supplemental-me.json"],
                Some(("PXL_20190704_222222123.MP.jpg.supplemental-me.json", Exact)),
            ),
            (
                "IMG_20190704_101112.jpg",
                &["IMG_20190704_101112.jpg.supp.json"],
                Some(("IMG_20190704_101112.jpg.supp.json", Exact)),
            ),
            (
                "Screenshot_20190704-101112_Chat.jpg",
                &["Screenshot_20190704-101112_Chat.jpg.s.json"],
                Some(("Screenshot_20190704-101112_Chat.jpg.s.json", Exact)),
            ),
            ("a.jpg", &["a.jpg..json"], Some(("a.jpg..json", Exact))),
            (
                "IMG_20190704_101112.jpg",
                &[
                    "IMG_20190704_101112.jpg.supplemental-metadata.json",
                    "IMG_20190704_101112.jpg.json",
                ],
                Some(("IMG_20190704_101112.jpg.supplemental-metadata.json", Exact)),
            ),
            // The "(n)" moves to the end of the sidecar name.
            (
                "IMG_0001(1).jpg",
                &[
                    "IMG_0001.jpg.supplemental-metadata.json",
                    "IMG_0001.jpg.supplemental-metadata(1).json",
                ],
                Some(("IMG_0001.jpg.supplemental-metadata(1).json", Duplicate)),
            ),
            (
                "IMG_0001(1).jpg",
                &["IMG_0001.jpg.json", "IMG_0001.jpg(1).json"],
                Some(("IMG_0001.jpg(1).json", Duplicate)),
            ),
            (
                "IMG_0001.jpg",
                &["IMG_0001.jpg(1).json", "IMG_0001.jpg.json"],
                Some(("IMG_0001.jpg.json", Exact)),
            ),
            (
                "IMG_3479(2).JPG",
                &["IMG_3479.JPG(2).json"],
                Some(("IMG_3479.JPG(2).json", Duplicate)),
            ),
            // A real "(1)" in the name wins over the duplicate rule.
            (
                "foto(1).jpg",
                &["foto(1).jpg.json", "foto.jpg(1).json"],
                Some(("foto(1).jpg.json", Exact)),
            ),
            ("DSC_0104(1).JPG", &["DSC_0104.JPG.json"], None),
            // Sidecar names cut at 51 characters into the media name.
            (
                "original_1d4caa6f-16c6-4c3d-901b-9387de10e528_P.jpg",
                &["original_1d4caa6f-16c6-4c3d-901b-9387de10e528_.json"],
                Some(("original_1d4caa6f-16c6-4c3d-901b-9387de10e528_.json", Truncated)),
            ),
            (
                "original_1d4caa6f-16c6-4c3d-901b-9387de10e528_P(1).jpg",
                &["original_1d4caa6f-16c6-4c3d-901b-9387de10e528_.json"],
                Some(("original_1d4caa6f-16c6-4c3d-901b-9387de10e528_.json", Truncated)),
            ),
            (
                "original_1d4caa6f-16c6-4c3d-901b-9387de10e528_P(1).jpg",
                &[
                    "original_1d4caa6f-16c6-4c3d-901b-9387de10e528_.json",
                    "original_1d4caa6f-16c6-4c3d-901b-9387de10e528_(1).json",
                ],
                Some(("original_1d4caa6f-16c6-4c3d-901b-9387de10e528_(1).json", Duplicate)),
            ),
            (
                "PXL_20230809_203449253.LONG_EXPOSURE-02.ORIGINAL.jpg",
                &["PXL_20230809_203449253.LONG_EXPOSURE-02.ORIGINA.json"],
                Some(("PXL_20230809_203449253.LONG_EXPOSURE-02.ORIGINA.json", Truncated)),
            ),
            (
                "Screenshot_2019-07-04-10-11-12-345_com.whatsapp.jpg",
                &["Screenshot_2019-07-04-10-11-12-345_com.whatsapp.j.json"],
                Some(("Screenshot_2019-07-04-10-11-12-345_com.whatsapp.j.json", Truncated)),
            ),
            // Short sidecars are never prefixes.
            ("IMG_12.jpg", &["IMG_1.json"], None),
            // Edited copies reuse the original's sidecar.
            (
                "IMG_1-edited.jpg",
                &["IMG_1.jpg.supplemental-metadata.json"],
                Some(("IMG_1.jpg.supplemental-metadata.json", Edited)),
            ),
            (
                "IMG_1-editado.jpg",
                &["IMG_1.jpg.json"],
                Some(("IMG_1.jpg.json", Edited)),
            ),
            (
                "IMG_1-bearbeitet.jpg",
                &["IMG_1.jpg.json"],
                Some(("IMG_1.jpg.json", Edited)),
            ),
            (
                "IMG_1-bewerkt.jpg",
                &["IMG_1.jpg.json"],
                Some(("IMG_1.jpg.json", Edited)),
            ),
            (
                "IMG_1-modificato.jpg",
                &["IMG_1.jpg.json"],
                Some(("IMG_1.jpg.json", Edited)),
            ),
            (
                "PXL_20220405_090123740.PORTRAIT-modifié.jpg",
                &["PXL_20220405_090123740.PORTRAIT.jpg.json"],
                Some(("PXL_20220405_090123740.PORTRAIT.jpg.json", Edited)),
            ),
            (
                "IMG_1-edited(1).jpg",
                &["IMG_1.jpg.json", "IMG_1.jpg.supplemental-metadata(1).json"],
                Some(("IMG_1.jpg.supplemental-metadata(1).json", Edited)),
            ),
            // Live / Motion photo videos take the still's sidecar.
            (
                "IMG_4488.MOV",
                &["IMG_4488.HEIC.supplemental-metadata.json"],
                Some(("IMG_4488.HEIC.supplemental-metadata.json", LivePhoto)),
            ),
            (
                "IMG_4488(1).MP4",
                &[
                    "IMG_4488.HEIC.supplemental-metadata.json",
                    "IMG_4488.HEIC.supplemental-metadata(1).json",
                ],
                Some(("IMG_4488.HEIC.supplemental-metadata(1).json", LivePhoto)),
            ),
            (
                "PXL_20190704_222222123.MP",
                &["PXL_20190704_222222123.MP.jpg.supplemental-me.json"],
                Some(("PXL_20190704_222222123.MP.jpg.supplemental-me.json", LivePhoto)),
            ),
            (
                "IMG_4488.MOV",
                &["IMG_4488.HEIC.json", "IMG_4488.MOV.json"],
                Some(("IMG_4488.MOV.json", Exact)),
            ),
            ("IMG_4488.jpg", &["IMG_4488.MOV.json"], None),
            // Unicode forms differ between macOS folders and zips.
            (
                "Café.jpg",
                &["Cafe\u{301}.jpg.json"],
                Some(("Cafe\u{301}.jpg.json", Exact)),
            ),
            ("IMG_1.jpg", &["IMG_2.jpg.json"], None),
            ("IMG_1.jpg", &[], None),
        ];
        for (media, jsons, expected) in cases {
            let got = matched(&[media], jsons).remove(0);
            let expected = expected.map(|(name, rule)| (name.to_string(), rule));
            assert_eq!(got, expected, "{media} with {jsons:?}");
        }
    }

    #[test]
    fn matches_whole_directory() {
        use SidecarMatchRule::*;
        let media = [
            "IMG_4488.HEIC",
            "IMG_4488.MOV",
            "IMG_4488-edited.HEIC",
            "IMG_9.jpg",
            "lonely.png",
        ];
        let jsons = ["IMG_4488.HEIC.supplemental-metadata.json", "IMG_9.jpg.json"];
        let got = matched(&media, &jsons);
        let rules: Vec<_> = got
            .iter()
            .map(|m| m.as_ref().map(|(name, rule)| (name.as_str(), *rule)))
            .collect();
        assert_eq!(
            rules,
            vec![
                Some((jsons[0], Exact)),
                Some((jsons[0], LivePhoto)),
                Some((jsons[0], Edited)),
                Some((jsons[1], Exact)),
                None,
            ]
        );
    }

    #[test]
    fn matches_by_title_last() {
        use SidecarMatchRule::*;
        let long_title = "Screenshot_20190704-101112_Some Very Long Application Name.jpg";
        let cut_media = "Screenshot_20190704-101112_Some Very Long A.jpg";
        assert_eq!(cut_media.chars().count(), MEDIA_NAME_LIMIT);
        let jsons = [
            SidecarCandidate {
                name: "weird-name.json",
                title: Some("holiday.jpg"),
            },
            SidecarCandidate {
                name: "Screenshot_20190704-101112_Some Very Long A.jp.json",
                title: Some(long_title),
            },
            SidecarCandidate {
                name: "IMG_1.jpg.json",
                title: Some("holiday.jpg"),
            },
            SidecarCandidate {
                name: "other.json",
                title: Some("dup.jpg"),
            },
        ];
        let media = [
            "holiday.jpg",
            "holiday-edited.jpg",
            "IMG_1.jpg",
            "dup(1).jpg",
            "short.jpg",
        ];
        let got = match_sidecars(&media, &jsons);
        assert_eq!(
            got[0],
            Some(SidecarMatch {
                sidecar: 0,
                rule: Title
            })
        );
        assert_eq!(
            got[1],
            Some(SidecarMatch {
                sidecar: 0,
                rule: Edited
            })
        );
        assert_eq!(
            got[2],
            Some(SidecarMatch {
                sidecar: 2,
                rule: Exact
            })
        );
        assert_eq!(
            got[3],
            Some(SidecarMatch {
                sidecar: 3,
                rule: Title
            })
        );
        assert_eq!(got[4], None);

        let cut = match_sidecars(&[cut_media], &jsons[1..2]);
        assert_eq!(
            cut[0],
            Some(SidecarMatch {
                sidecar: 0,
                rule: Truncated
            })
        );
        let by_title = match_sidecars(
            &[cut_media],
            &[SidecarCandidate {
                name: "x.json",
                title: Some(long_title),
            }],
        );
        assert_eq!(
            by_title[0],
            Some(SidecarMatch {
                sidecar: 0,
                rule: Title
            })
        );
        // A sidecar already matched by name is not reused by title.
        let taken = [SidecarCandidate {
            name: "a.jpg.json",
            title: Some("b.jpg"),
        }];
        assert_eq!(match_sidecars(&["a.jpg", "b.jpg"], &taken)[1], None);
    }

    struct Fixture {
        entries: Vec<TakeoutEntryInfo>,
        sidecars: HashMap<EntryKey, TakeoutSidecar>,
        albums: HashMap<EntryKey, TakeoutAlbumMetadata>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                entries: Vec::new(),
                sidecars: HashMap::new(),
                albums: HashMap::new(),
            }
        }

        fn media(&mut self, source: usize, path: &str, size: u64) -> &mut Self {
            self.entries.push(TakeoutEntryInfo {
                source_index: source,
                path: path.to_string(),
                size_bytes: size,
            });
            self
        }

        fn sidecar(&mut self, source: usize, path: &str, json: &[u8]) -> &mut Self {
            self.media(source, path, json.len() as u64);
            self.sidecars
                .insert(EntryKey::new(source, path), TakeoutSidecar::parse(json).unwrap());
            self
        }

        fn album(&mut self, source: usize, path: &str, json: &[u8]) -> &mut Self {
            self.media(source, path, json.len() as u64);
            self.albums
                .insert(EntryKey::new(source, path), TakeoutAlbumMetadata::parse(json).unwrap());
            self
        }

        fn plan(&self) -> TakeoutPlan {
            build_plan(&self.entries, &self.sidecars, &self.albums)
        }
    }

    fn album_ref(key: &str, title: &str) -> TakeoutAlbumRef {
        TakeoutAlbumRef {
            key: key.to_string(),
            title: title.to_string(),
        }
    }

    fn album_count(key: &str, title: &str, items: u64) -> TakeoutAlbumCount {
        TakeoutAlbumCount {
            key: key.to_string(),
            title: title.to_string(),
            items,
        }
    }

    fn item<'a>(plan: &'a TakeoutPlan, rel: &str) -> &'a TakeoutPlanItem {
        plan.items
            .iter()
            .find(|item| item.rel_path == rel)
            .unwrap_or_else(|| panic!("no item {rel}"))
    }

    #[test]
    fn builds_plan_across_zips() {
        let mut f = Fixture::new();
        let year = format!("{ROOT}/Photos from 2019");
        let album = format!("{ROOT}/Vacaciones");
        f.media(0, &format!("{year}/IMG_1.jpg"), 1000)
            .media(0, &format!("{year}/IMG_1-editado.jpg"), 900)
            .media(0, &format!("{year}/IMG_2.MOV"), 5000)
            .media(0, &format!("{year}/nojson.png"), 10)
            .media(0, &format!("{ROOT}/Papelera/gone.jpg"), 77)
            .media(1, &format!("{year}/deleted.jpg"), 66)
            .media(1, &format!("{album}/IMG_1.jpg"), 1000)
            .media(1, &format!("{album}/shared.jpg"), 300)
            .media(1, "Takeout/archive_browser.html", 5)
            .media(1, "Takeout/Drive/doc.jpg", 5)
            .media(1, "../evil.jpg", 5);
        // Sidecars in the other zip than their media.
        f.sidecar(
            1,
            &format!("{year}/IMG_1.jpg.supplemental-metadata.json"),
            &sidecar_json(
                "IMG_1.jpg",
                "1562235072",
                r#", "favorited": true, "geoData": {"latitude": 10.4, "longitude": -75.5}"#,
            ),
        )
        .sidecar(
            0,
            &format!("{year}/IMG_2.MOV.supplemental-metadata.json"),
            &sidecar_json("IMG_2.MOV", "1562235999", ""),
        )
        .sidecar(
            0,
            &format!("{year}/deleted.jpg.json"),
            &sidecar_json("deleted.jpg", "1", r#", "trashed": true"#),
        )
        .sidecar(
            0,
            &format!("{album}/IMG_1.jpg.supplemental-metadata.json"),
            &sidecar_json("IMG_1.jpg", "1562235072", ""),
        )
        .sidecar(
            0,
            &format!("{album}/shared.jpg.json"),
            &sidecar_json("shared.jpg", "1500000000", ""),
        )
        .album(
            0,
            &format!("{album}/metadata.json"),
            br#"{"title": "Vacaciones en Cartagena"}"#,
        );

        let plan = f.plan();
        assert!(plan.has_photos_root);
        assert_eq!(plan.rejected_paths, 1);
        // Zip 0 then zip 1, each in listing order; the album copy of IMG_1.jpg (zip 1) merged into the year item.
        let rels: Vec<&str> = plan.items.iter().map(|item| item.rel_path.as_str()).collect();
        assert_eq!(
            rels,
            [
                "Photos from 2019/IMG_1.jpg",
                "Photos from 2019/IMG_1-editado.jpg",
                "Photos from 2019/IMG_2.MOV",
                "Photos from 2019/nojson.png",
                "Vacaciones/shared.jpg",
            ]
        );

        let original = item(&plan, "Photos from 2019/IMG_1.jpg");
        assert_eq!(original.source_index, 0);
        assert_eq!(original.path, format!("{year}/IMG_1.jpg"));
        assert_eq!(
            original.sidecar,
            Some(EntryKey::new(1, format!("{year}/IMG_1.jpg.supplemental-metadata.json")))
        );
        assert_eq!(original.taken_ms, Some(1_562_235_072_000));
        assert_eq!(original.location, Some((10.4, -75.5)));
        assert!(original.favorited && !original.edited_copy);
        assert_eq!(original.albums, [album_ref("Vacaciones", "Vacaciones en Cartagena")]);

        let edited = item(&plan, "Photos from 2019/IMG_1-editado.jpg");
        assert!(edited.edited_copy && edited.favorited);
        assert_eq!(edited.match_rule, Some(SidecarMatchRule::Edited));
        assert!(edited.albums.is_empty());

        let video = item(&plan, "Photos from 2019/IMG_2.MOV");
        assert_eq!(video.kind, TakeoutMediaKind::Video);
        assert_eq!(video.taken_ms, Some(1_562_235_999_000));
        assert_eq!(
            item(&plan, "Vacaciones/shared.jpg").albums,
            [album_ref("Vacaciones", "Vacaciones en Cartagena")]
        );
        assert_eq!(item(&plan, "Photos from 2019/nojson.png").sidecar, None);

        assert_eq!(
            plan.preview,
            TakeoutPreview {
                photos: 4,
                videos: 1,
                total_bytes: 1000 + 900 + 5000 + 10 + 300,
                albums: vec![album_count("Vacaciones", "Vacaciones en Cartagena", 2)],
                favorites: 2,
                with_location: 2,
                without_sidecar: 1,
                edited_copies: 1,
                skipped_trash: 2,
            }
        );
    }

    #[test]
    fn plan_for_a_folder_that_is_the_photos_folder() {
        let mut f = Fixture::new();
        f.media(0, "Photos from 2020/a.jpg", 1)
            .sidecar(
                0,
                "Photos from 2020/a.jpg.json",
                &sidecar_json("a.jpg", "1580000000", ""),
            )
            .media(0, "Boda/b.jpg", 2)
            .media(0, "Archive/c.jpg", 3)
            .media(0, "Trash/d.jpg", 4)
            .media(0, "e.jpg", 5);
        let plan = f.plan();
        assert!(plan.has_photos_root);
        assert_eq!(plan.items.len(), 4);
        assert_eq!(item(&plan, "Photos from 2020/a.jpg").taken_ms, Some(1_580_000_000_000));
        assert_eq!(item(&plan, "Boda/b.jpg").albums, [album_ref("Boda", "Boda")]);
        let archived = item(&plan, "Archive/c.jpg");
        assert!(archived.archived && archived.albums.is_empty());
        assert!(item(&plan, "e.jpg").albums.is_empty());
        assert_eq!(plan.preview.skipped_trash, 1);
        assert_eq!(plan.preview.albums, vec![album_count("Boda", "Boda", 1)]);
    }

    #[test]
    fn plan_for_a_takeout_folder_and_old_album_metadata() {
        let mut f = Fixture::new();
        f.media(0, "Google Photos/Trip/x.jpg", 1)
            .album(
                0,
                "Google Photos/Trip/metadata.json",
                br#"{"albumData": {"title": "Trip to Lima"}}"#,
            )
            .media(0, "Google Photos/Empty album/y.txt", 1)
            .album(0, "Google Photos/Empty album/metadata.json", br#"{"title": "Nothing"}"#);
        let plan = f.plan();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].albums, [album_ref("Trip", "Trip to Lima")]);
        assert_eq!(plan.preview.albums.len(), 1);
    }

    #[test]
    fn same_file_in_two_albums_is_one_item() {
        let mut f = Fixture::new();
        let json = sidecar_json("a.jpg", "1580000000", "");
        f.media(0, &format!("{ROOT}/A/a.jpg"), 10)
            .sidecar(0, &format!("{ROOT}/A/a.jpg.json"), &json)
            .media(0, &format!("{ROOT}/B/a.jpg"), 10)
            .sidecar(
                0,
                &format!("{ROOT}/B/a.jpg.json"),
                &sidecar_json("a.jpg", "1580000000", r#", "favorited": true"#),
            )
            // Same name, different bytes: a different photo.
            .media(0, &format!("{ROOT}/C/a.jpg"), 11)
            .sidecar(0, &format!("{ROOT}/C/a.jpg.json"), &json);
        let plan = f.plan();
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.items[0].albums, [album_ref("A", "A"), album_ref("B", "B")]);
        assert!(plan.items[0].favorited);
        assert_eq!(plan.items[1].albums, [album_ref("C", "C")]);
        assert_eq!(plan.preview.favorites, 1);
        assert_eq!(
            plan.preview
                .albums
                .iter()
                .map(|a| (a.title.as_str(), a.items))
                .collect::<Vec<_>>(),
            [("A", 1), ("B", 1), ("C", 1)]
        );
    }

    #[test]
    fn not_a_takeout() {
        let mut f = Fixture::new();
        f.media(0, "Pictures/a.jpg", 1).media(0, "b.jpg", 1);
        let plan = f.plan();
        assert!(!plan.has_photos_root);
        assert!(plan.items.is_empty());
        assert_eq!(plan.preview, TakeoutPreview::default());
    }

    #[test]
    fn duplicate_paths_across_sources_are_planned_once() {
        let mut f = Fixture::new();
        f.media(0, &format!("{ROOT}/Photos from 2019/a.jpg"), 1)
            .media(1, &format!("{ROOT}/Photos from 2019/a.jpg"), 1);
        let plan = f.plan();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].source_index, 0);
    }

    #[test]
    fn albums_with_the_same_title_stay_apart() {
        let mut f = Fixture::new();
        f.media(0, &format!("{ROOT}/Trip/a.jpg"), 1)
            .album(0, &format!("{ROOT}/Trip/metadata.json"), br#"{"title": "Trip"}"#)
            .media(0, &format!("{ROOT}/Trip(1)/b.jpg"), 2)
            .media(0, &format!("{ROOT}/Trip(1)/c.jpg"), 3)
            .album(0, &format!("{ROOT}/Trip(1)/metadata.json"), br#"{"title": "Trip"}"#)
            // The same photo in both albums: one item in both.
            .media(0, &format!("{ROOT}/Trip/d.jpg"), 4)
            .media(0, &format!("{ROOT}/Trip(1)/d.jpg"), 4);
        let plan = f.plan();
        assert_eq!(item(&plan, "Trip/a.jpg").albums, [album_ref("Trip", "Trip")]);
        assert_eq!(item(&plan, "Trip(1)/b.jpg").albums, [album_ref("Trip(1)", "Trip")]);
        assert_eq!(
            item(&plan, "Trip/d.jpg").albums,
            [album_ref("Trip", "Trip"), album_ref("Trip(1)", "Trip")]
        );
        assert_eq!(
            plan.preview.albums,
            [album_count("Trip", "Trip", 2), album_count("Trip(1)", "Trip", 3)]
        );
    }

    #[test]
    fn drive_folder_named_google_photos_is_not_imported() {
        let mut f = Fixture::new();
        f.media(0, &format!("{ROOT}/Photos from 2019/a.jpg"), 1)
            .media(0, "Takeout/Drive/Google Photos/scan.jpg", 2)
            .media(1, "Takeout/Drive/Google Photos/Photos from 2019/b.jpg", 3);
        let plan = f.plan();
        let rels: Vec<&str> = plan.items.iter().map(|item| item.rel_path.as_str()).collect();
        assert_eq!(rels, ["Photos from 2019/a.jpg"]);

        let mut drive_only = Fixture::new();
        drive_only.media(0, "Takeout/Drive/Google Photos/scan.jpg", 2);
        assert!(!drive_only.plan().has_photos_root);
    }

    #[test]
    fn items_follow_each_source_listing_order() {
        let mut f = Fixture::new();
        // Zip 1 is listed first and not sorted by name; album copies are listed before their year copy.
        f.media(1, &format!("{ROOT}/Photos from 2018/z.jpg"), 1)
            .media(1, &format!("{ROOT}/Album/y.jpg"), 2)
            .media(1, &format!("{ROOT}/Photos from 2018/a.jpg"), 3)
            .media(0, &format!("{ROOT}/Photos from 2020/m.jpg"), 4)
            .media(0, &format!("{ROOT}/Album/b.jpg"), 5)
            .media(0, &format!("{ROOT}/Photos from 2019/b.jpg"), 5)
            .media(0, &format!("{ROOT}/Photos from 2019/a.jpg"), 6);
        let plan = f.plan();
        let order: Vec<(usize, &str)> = plan
            .items
            .iter()
            .map(|item| (item.source_index, item.rel_path.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                (0, "Photos from 2020/m.jpg"),
                (0, "Photos from 2019/b.jpg"),
                (0, "Photos from 2019/a.jpg"),
                (1, "Photos from 2018/z.jpg"),
                (1, "Album/y.jpg"),
                (1, "Photos from 2018/a.jpg"),
            ]
        );
        assert_eq!(
            item(&plan, "Photos from 2019/b.jpg").albums,
            [album_ref("Album", "Album")]
        );
    }

    /// One year folder with 20 000 Live Photos (HEIC + MOV, the MOV without its own sidecar) and a cut-name and a
    /// title-only file per pair: every matching rule must stay a lookup, not a scan of the directory.
    #[test]
    fn large_directory_matches_quickly() {
        const PAIRS: usize = 20_000;
        let mut f = Fixture::new();
        let year = format!("{ROOT}/Photos from 2021");
        for i in 0..PAIRS {
            f.media(0, &format!("{year}/IMG_{i:05}.HEIC"), 100)
                .media(0, &format!("{year}/IMG_{i:05}.MOV"), 200);
            f.sidecars.insert(
                EntryKey::new(0, format!("{year}/IMG_{i:05}.HEIC.supplemental-metadata.json")),
                TakeoutSidecar {
                    title: Some(format!("IMG_{i:05}.HEIC")),
                    taken_ms: Some(1_600_000_000_000 + i as i64),
                    ..TakeoutSidecar::default()
                },
            );
        }
        for i in 0..PAIRS / 10 {
            f.media(
                0,
                &format!("{year}/original_{i:08}-16c6-4c3d-901b-9387de10e528_P.jpg"),
                50,
            )
            .media(0, &format!("{year}/renamed_{i:05}.jpg"), 60);
            f.sidecars.insert(
                EntryKey::new(0, format!("{year}/original_{i:08}-16c6-4c3d-901b-9387de10e528_.json")),
                TakeoutSidecar::default(),
            );
            f.sidecars.insert(
                EntryKey::new(0, format!("{year}/x{i:05}.json")),
                TakeoutSidecar {
                    title: Some(format!("renamed_{i:05}.jpg")),
                    ..TakeoutSidecar::default()
                },
            );
        }
        let started = std::time::Instant::now();
        let plan = f.plan();
        eprintln!("{} items planned in {:?}", plan.items.len(), started.elapsed());
        assert_eq!(plan.items.len(), PAIRS * 2 + PAIRS / 5);
        assert_eq!(plan.preview.without_sidecar, 0);
        let rules: HashSet<_> = plan.items.iter().filter_map(|item| item.match_rule).collect();
        use SidecarMatchRule::*;
        assert_eq!(rules, HashSet::from([Exact, LivePhoto, Truncated, Title]));
    }
}
