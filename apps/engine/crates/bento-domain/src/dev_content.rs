//! What a folder upload or a folder backup leaves out by default: developer bulk that any machine can rebuild
//! (dependency trees, Python environments, version-control metadata, build output and caches) and whatever the
//! folder's own `.gitignore` files ignore. Pure rules: callers supply what a directory contains, from the disk
//! (backup scanner) or from a list of picked paths (Drive folder upload, [`plan_upload`]).

use std::collections::{BTreeMap, HashMap, HashSet};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::Serialize;

pub const GITIGNORE: &str = ".gitignore";
/// A `.gitignore` larger than this is not read (no real one comes close).
pub const MAX_GITIGNORE_BYTES: u64 = 1024 * 1024;

/// Why a folder or file is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// `.git`, `.hg`, `.svn`...
    VersionControl,
    /// `node_modules`, `vendor` next to `composer.json`, `Pods` next to `Podfile`...
    Dependencies,
    /// Any folder with a `pyvenv.cfg` (venv/virtualenv, whatever its name) or `conda-meta` (conda), `.tox`...
    PythonEnvironment,
    /// `target` next to `Cargo.toml`, `build` next to `build.gradle`, `.next`...
    BuildOutput,
    /// `__pycache__`, `.pytest_cache`, any folder tagged with `CACHEDIR.TAG`...
    Cache,
    /// Ignored by a `.gitignore` of the folder being added.
    Gitignore,
}

/// Folders left out by name alone, wherever they are.
const BY_NAME: &[(&str, SkipReason)] = &[
    (".git", SkipReason::VersionControl),
    (".hg", SkipReason::VersionControl),
    (".svn", SkipReason::VersionControl),
    (".bzr", SkipReason::VersionControl),
    (".jj", SkipReason::VersionControl),
    ("_darcs", SkipReason::VersionControl),
    ("node_modules", SkipReason::Dependencies),
    ("bower_components", SkipReason::Dependencies),
    ("jspm_packages", SkipReason::Dependencies),
    (".pnpm-store", SkipReason::Dependencies),
    (".yarn", SkipReason::Dependencies),
    (".dart_tool", SkipReason::Dependencies),
    (".pub-cache", SkipReason::Dependencies),
    ("elm-stuff", SkipReason::Dependencies),
    (".venv", SkipReason::PythonEnvironment),
    ("__pypackages__", SkipReason::PythonEnvironment),
    (".tox", SkipReason::PythonEnvironment),
    (".nox", SkipReason::PythonEnvironment),
    (".gradle", SkipReason::BuildOutput),
    (".next", SkipReason::BuildOutput),
    (".nuxt", SkipReason::BuildOutput),
    (".svelte-kit", SkipReason::BuildOutput),
    (".angular", SkipReason::BuildOutput),
    (".turbo", SkipReason::BuildOutput),
    (".parcel-cache", SkipReason::BuildOutput),
    (".expo", SkipReason::BuildOutput),
    (".terraform", SkipReason::BuildOutput),
    (".stack-work", SkipReason::BuildOutput),
    ("dist-newstyle", SkipReason::BuildOutput),
    (".zig-cache", SkipReason::BuildOutput),
    ("zig-cache", SkipReason::BuildOutput),
    ("__pycache__", SkipReason::Cache),
    (".mypy_cache", SkipReason::Cache),
    (".pytest_cache", SkipReason::Cache),
    (".ruff_cache", SkipReason::Cache),
    (".hypothesis", SkipReason::Cache),
    (".ipynb_checkpoints", SkipReason::Cache),
    (".sass-cache", SkipReason::Cache),
];

/// Folders left out when they contain one of these entries.
const BY_CHILD: &[(&str, SkipReason)] = &[
    ("pyvenv.cfg", SkipReason::PythonEnvironment),
    ("conda-meta", SkipReason::PythonEnvironment),
    // https://bford.info/cachedir/ (Cargo's `target`, many tools' caches).
    ("CACHEDIR.TAG", SkipReason::Cache),
];

/// Folders with a common name, left out only next to the project file that makes them generated.
const BY_SIBLING: &[(&str, &[&str], SkipReason)] = &[
    ("target", &["Cargo.toml", "pom.xml"], SkipReason::BuildOutput),
    (
        "build",
        &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
        ],
        SkipReason::BuildOutput,
    ),
    (".build", &["Package.swift"], SkipReason::BuildOutput),
    (
        "_build",
        &["mix.exs", "dune-project", "rebar.config"],
        SkipReason::BuildOutput,
    ),
    ("deps", &["mix.exs"], SkipReason::Dependencies),
    ("zig-out", &["build.zig"], SkipReason::BuildOutput),
    ("vendor", &["composer.json", "go.mod"], SkipReason::Dependencies),
    ("Pods", &["Podfile"], SkipReason::Dependencies),
    ("Carthage", &["Cartfile"], SkipReason::Dependencies),
];

/// The rule a folder name alone triggers (no look at its contents or neighbours).
pub fn dev_folder_name(name: &str) -> Option<SkipReason> {
    BY_NAME
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, reason)| *reason)
}

/// Why the folder `name` is developer bulk, given what it holds (`has_child`) and what sits next to it
/// (`has_sibling`), or None.
pub fn dev_folder_reason(
    name: &str,
    has_child: impl Fn(&str) -> bool,
    has_sibling: impl Fn(&str) -> bool,
) -> Option<SkipReason> {
    if let Some(reason) = dev_folder_name(name) {
        return Some(reason);
    }
    if let Some((_, _, reason)) = BY_SIBLING
        .iter()
        .find(|(candidate, markers, _)| *candidate == name && markers.iter().any(|marker| has_sibling(marker)))
    {
        return Some(*reason);
    }
    BY_CHILD
        .iter()
        .find(|(marker, _)| has_child(marker))
        .map(|(_, reason)| *reason)
}

/// The `.gitignore` files met so far, each scoped to its folder (POSIX path relative to the added folder, `""` for
/// the folder itself). A deeper file overrides a shallower one, as in git.
#[derive(Debug, Default, Clone)]
pub struct IgnoreRules {
    layers: Vec<(String, Gitignore)>,
}

impl IgnoreRules {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the `.gitignore` of `dir`. Lines git would reject are skipped, the rest still apply.
    pub fn add(&mut self, dir: &str, contents: &str) {
        let mut builder = GitignoreBuilder::new("");
        for line in contents.lines() {
            let _ = builder.add_line(None, line);
        }
        if let Ok(rules) = builder.build()
            && !rules.is_empty()
        {
            self.layers.push((trim_slashes(dir).to_owned(), rules));
            // Deepest first, so the first layer with an opinion decides.
            self.layers
                .sort_by_key(|(dir, _)| std::cmp::Reverse(if dir.is_empty() { 0 } else { dir.split('/').count() }));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Whether `path` (relative to the added folder) is ignored by itself; its parents are not looked at, because a
    /// walk never enters an ignored folder.
    pub fn is_ignored(&self, path: &str, is_dir: bool) -> bool {
        let path = trim_slashes(path);
        for (dir, rules) in &self.layers {
            let Some(inner) = inside(path, dir) else {
                continue;
            };
            let matched = rules.matched(inner, is_dir);
            if matched.is_ignore() {
                return true;
            }
            if matched.is_whitelist() {
                return false;
            }
        }
        false
    }

    /// Whether `path` or any folder above it is ignored.
    pub fn is_ignored_with_parents(&self, path: &str, is_dir: bool) -> bool {
        let path = trim_slashes(path);
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        (1..parts.len()).any(|end| self.is_ignored(&parts[..end].join("/"), true)) || self.is_ignored(path, is_dir)
    }
}

/// A folder (or single file) a folder upload leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedEntry {
    /// POSIX path as picked, e.g. `proyecto/node_modules`.
    pub path: String,
    pub reason: SkipReason,
    /// Picked files under it (1 for a file).
    pub files: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UploadPlan {
    /// Indexes into the picked paths that are uploaded, in their order.
    pub kept: Vec<usize>,
    /// What is left out, outermost first, by path.
    pub skipped: Vec<SkippedEntry>,
}

/// Applies the rules to the files of a picked folder: `paths` are their POSIX paths relative to the pick (as a
/// browser reports them), `gitignores` the contents of picked `.gitignore` files by path.
pub fn plan_upload(paths: &[String], gitignores: &BTreeMap<String, String>) -> UploadPlan {
    let mut children: HashMap<&str, HashSet<&str>> = HashMap::new();
    for path in paths {
        let path = trim_slashes(path);
        let mut parent = "";
        for (index, _) in path.match_indices('/').chain(std::iter::once((path.len(), ""))) {
            let current = &path[..index];
            let name = current.rsplit('/').next().unwrap_or(current);
            children.entry(parent).or_default().insert(name);
            parent = current;
        }
    }

    let mut rules = IgnoreRules::new();
    for (path, contents) in gitignores {
        let (dir, name) = trim_slashes(path).rsplit_once('/').unwrap_or(("", trim_slashes(path)));
        if name == GITIGNORE {
            rules.add(dir, contents);
        }
    }

    let empty = HashSet::new();
    let contains = |dir: &str, name: &str| children.get(dir).unwrap_or(&empty).contains(name);
    // Folder path -> the outermost skipped folder above or at it, with its reason.
    let mut verdicts: HashMap<String, Option<(String, SkipReason)>> = HashMap::new();
    let mut skipped: BTreeMap<String, SkippedEntry> = BTreeMap::new();
    let mut kept = Vec::new();

    for (index, path) in paths.iter().enumerate() {
        let path = trim_slashes(path);
        let (dir, _) = path.rsplit_once('/').unwrap_or(("", path));
        let verdict = folder_verdict(dir, &contains, &rules, &mut verdicts).or_else(|| {
            rules
                .is_ignored(path, false)
                .then(|| (path.to_owned(), SkipReason::Gitignore))
        });
        match verdict {
            None => kept.push(index),
            Some((root, reason)) => {
                skipped
                    .entry(root.clone())
                    .or_insert(SkippedEntry {
                        path: root,
                        reason,
                        files: 0,
                    })
                    .files += 1;
            }
        }
    }
    UploadPlan {
        kept,
        skipped: skipped.into_values().collect(),
    }
}

fn folder_verdict(
    dir: &str,
    contains: &impl Fn(&str, &str) -> bool,
    rules: &IgnoreRules,
    verdicts: &mut HashMap<String, Option<(String, SkipReason)>>,
) -> Option<(String, SkipReason)> {
    if dir.is_empty() {
        return None;
    }
    if let Some(verdict) = verdicts.get(dir) {
        return verdict.clone();
    }
    let (parent, name) = dir.rsplit_once('/').unwrap_or(("", dir));
    let verdict = folder_verdict(parent, contains, rules, verdicts).or_else(|| {
        dev_folder_reason(name, |child| contains(dir, child), |sibling| contains(parent, sibling))
            .or_else(|| rules.is_ignored(dir, true).then_some(SkipReason::Gitignore))
            .map(|reason| (dir.to_owned(), reason))
    });
    verdicts.insert(dir.to_owned(), verdict.clone());
    verdict
}

/// `path` relative to `dir` when inside it (`dir` empty means the added folder itself).
fn inside<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() {
        return Some(path);
    }
    path.strip_prefix(dir)?.strip_prefix('/')
}

fn trim_slashes(path: &str) -> &str {
    path.trim_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn kept<'a>(items: &'a [&'a str], plan: &UploadPlan) -> Vec<&'a str> {
        plan.kept.iter().map(|index| items[*index]).collect()
    }

    #[test]
    fn developer_folders_are_recognised_by_name_contents_and_neighbours() {
        let none = |_: &str| false;
        assert_eq!(
            dev_folder_reason("node_modules", none, none),
            Some(SkipReason::Dependencies)
        );
        assert_eq!(dev_folder_reason(".git", none, none), Some(SkipReason::VersionControl));
        assert_eq!(
            dev_folder_reason("entorno", |child| child == "pyvenv.cfg", none),
            Some(SkipReason::PythonEnvironment)
        );
        assert_eq!(
            dev_folder_reason("anything", |child| child == "CACHEDIR.TAG", none),
            Some(SkipReason::Cache)
        );
        assert_eq!(dev_folder_reason("target", none, none), None);
        assert_eq!(
            dev_folder_reason("target", none, |sibling| sibling == "Cargo.toml"),
            Some(SkipReason::BuildOutput)
        );
        assert_eq!(dev_folder_reason("build", none, |sibling| sibling == "notas.txt"), None);
        assert_eq!(dev_folder_reason("Fotos", none, none), None);
    }

    #[test]
    fn gitignore_rules_follow_git() {
        let mut rules = IgnoreRules::new();
        rules.add("", "*.log\n/dist\nsecret/\n!keep.log\n");
        rules.add("app", "*.tmp\n!important.log\n");
        assert!(rules.is_ignored("a.log", false));
        assert!(rules.is_ignored("deep/b.log", false));
        assert!(!rules.is_ignored("keep.log", false));
        assert!(rules.is_ignored("dist", true));
        assert!(!rules.is_ignored("sub/dist", true));
        assert!(rules.is_ignored("secret", true));
        assert!(!rules.is_ignored("secret", false));
        assert!(rules.is_ignored("app/x.tmp", false));
        assert!(!rules.is_ignored("x.tmp", false));
        assert!(!rules.is_ignored("app/important.log", false));
        assert!(rules.is_ignored_with_parents("dist/bundle.js", false));
        assert!(!rules.is_ignored_with_parents("src/main.rs", false));
    }

    #[test]
    fn an_upload_plan_skips_bulk_and_ignored_files_and_counts_them() {
        let items = [
            "proyecto/.gitignore",
            "proyecto/go.mod",
            "proyecto/main.go",
            "proyecto/.env",
            "proyecto/debug.log",
            "proyecto/.git/HEAD",
            "proyecto/.git/objects/ab/cdef",
            "proyecto/web/package.json",
            "proyecto/web/node_modules/react/index.js",
            "proyecto/web/node_modules/react/package.json",
            "proyecto/env/pyvenv.cfg",
            "proyecto/env/lib/site.py",
            "proyecto/rust/Cargo.toml",
            "proyecto/rust/target/debug/app",
            "proyecto/vendor/x/y.go",
            "proyecto/out/report.txt",
            "fotos/target/IMG_1.jpg",
        ];
        let mut gitignores = BTreeMap::new();
        gitignores.insert("proyecto/.gitignore".to_string(), ".env\n*.log\nout/\n".to_string());
        let plan = plan_upload(&paths(&items), &gitignores);
        assert_eq!(
            kept(&items, &plan),
            vec![
                "proyecto/.gitignore",
                "proyecto/go.mod",
                "proyecto/main.go",
                "proyecto/web/package.json",
                "proyecto/rust/Cargo.toml",
                "fotos/target/IMG_1.jpg",
            ]
        );
        let skipped: Vec<(&str, SkipReason, usize)> = plan
            .skipped
            .iter()
            .map(|entry| (entry.path.as_str(), entry.reason, entry.files))
            .collect();
        assert_eq!(
            skipped,
            vec![
                ("proyecto/.env", SkipReason::Gitignore, 1),
                ("proyecto/.git", SkipReason::VersionControl, 2),
                ("proyecto/debug.log", SkipReason::Gitignore, 1),
                ("proyecto/env", SkipReason::PythonEnvironment, 2),
                ("proyecto/out", SkipReason::Gitignore, 1),
                ("proyecto/rust/target", SkipReason::BuildOutput, 1),
                ("proyecto/vendor", SkipReason::Dependencies, 1),
                ("proyecto/web/node_modules", SkipReason::Dependencies, 2),
            ]
        );
    }

    #[test]
    fn a_gitignore_inside_a_skipped_folder_has_no_say() {
        let items = ["a/node_modules/x/.gitignore", "a/keep.txt"];
        let mut gitignores = BTreeMap::new();
        gitignores.insert("a/node_modules/x/.gitignore".to_string(), "*\n".to_string());
        gitignores.insert("a/.gitignore-not".to_string(), "*\n".to_string());
        let plan = plan_upload(&paths(&items), &gitignores);
        assert_eq!(kept(&items, &plan), vec!["a/keep.txt"]);
    }

    #[test]
    fn plain_files_with_no_rules_are_all_kept() {
        let items = ["foto.jpg", "docs/informe.pdf"];
        let plan = plan_upload(&paths(&items), &BTreeMap::new());
        assert_eq!(plan.kept, vec![0, 1]);
        assert!(plan.skipped.is_empty());
    }
}
