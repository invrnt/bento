//! More backup rules cases (scanner readability, `~` expansion, camera EXIF
//! sampling with real Exif).

use crate::backup::scanner::LocalFolderScanner;
use crate::backup::suggestions::{OsBackupSuggestions, SAMPLE_MAX_ENTRIES, SAMPLE_MAX_FILES, sample_camera_files};
use crate::media::test_builders::{ExifSpec, write_jpeg};
use bento_domain::backup::BackupSuggestionKind;

fn jpeg(path: &std::path::Path, make: Option<&str>) {
    let spec = ExifSpec {
        make: make.map(str::to_string),
        ..ExifSpec::default()
    };
    write_jpeg(path, (16, 16), make.map(|_| &spec));
}

#[cfg(unix)]
#[test]
fn unreadable_directories_are_reported() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let locked = tmp.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0)).unwrap();
    let info = LocalFolderScanner::new().inspect(locked.to_str().unwrap());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    let info = info.unwrap();
    // Root can read anything; the rule only bites for ordinary users.
    if std::fs::read_dir("/root").is_err() {
        assert!(info.exists && info.is_dir && !info.readable);
    }
}

#[test]
fn home_expansion_resolves_to_an_absolute_path() {
    let Some(home) = dirs::home_dir().filter(|home| home.is_dir()) else {
        eprintln!("skipping: no home directory");
        return;
    };
    let info = LocalFolderScanner::new().inspect("~").unwrap();
    assert!(info.exists && info.is_dir);
    assert!(info.path.is_absolute());
    assert_eq!(info.path, std::fs::canonicalize(&home).unwrap());
}

#[test]
fn folder_sample_counts_camera_exif() {
    let tmp = tempfile::tempdir().unwrap();
    let camera = tmp.path().join("camara");
    std::fs::create_dir_all(camera.join("2024")).unwrap();
    for index in 0..9 {
        jpeg(&camera.join(format!("2024/IMG_{index}.jpg")), Some("Google"));
    }
    jpeg(&camera.join("meme.jpg"), None);
    std::fs::write(camera.join("notes.txt"), "x").unwrap();
    assert_eq!(
        sample_camera_files(&camera, SAMPLE_MAX_FILES, SAMPLE_MAX_ENTRIES),
        (9, 10)
    );
    assert_eq!(sample_camera_files(&camera, 3, SAMPLE_MAX_ENTRIES).1, 3);

    std::fs::create_dir(tmp.path().join("Pictures")).unwrap();
    for index in 0..10 {
        jpeg(&tmp.path().join(format!("Pictures/IMG_{index}.jpg")), Some("Pixel"));
    }
    let suggestions = OsBackupSuggestions::new(
        Some(tmp.path().to_path_buf()),
        Some("darwin"),
        Some(std::collections::HashMap::new()),
    );
    let pictures = suggestions
        .suggestions()
        .into_iter()
        .find(|item| item.kind == BackupSuggestionKind::Pictures)
        .unwrap();
    assert!(pictures.recommended);
}

#[test]
fn developer_bulk_and_gitignored_paths_are_not_backed_up() {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let write = |relative: &str, contents: &str| {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    };
    write("proyecto/.gitignore", "*.log\nout/\n");
    write("proyecto/go.mod", "module x");
    write("proyecto/main.go", "package main");
    write("proyecto/debug.log", "x");
    write("proyecto/out/report.txt", "x");
    write("proyecto/web/node_modules/react/index.js", "x");
    write("proyecto/entorno/pyvenv.cfg", "home = /usr");
    write("proyecto/entorno/lib/site.py", "x");
    write("proyecto/rust/Cargo.toml", "[package]");
    write("proyecto/rust/target/debug/app", "x");
    write("proyecto/src/__pycache__/m.pyc", "x");
    write("fotos/target/IMG_1.jpg", "x");

    let scanner = LocalFolderScanner::new();
    let mut found: Vec<String> = scanner
        .scan(&root, None, &[])
        .into_iter()
        .map(|item| item.relative_path)
        .collect();
    found.sort();
    assert_eq!(
        found,
        vec![
            "fotos/target/IMG_1.jpg",
            "proyecto/go.mod",
            "proyecto/main.go",
            "proyecto/rust/Cargo.toml"
        ]
    );

    // Watcher-driven lookups apply the same rules from the backup root down.
    assert!(scanner.stat(&root, "proyecto/main.go").is_some());
    assert!(scanner.stat(&root, "proyecto/debug.log").is_none());
    assert!(scanner.stat(&root, "proyecto/out/report.txt").is_none());
    assert!(scanner.stat(&root, "proyecto/entorno/lib/site.py").is_none());
    assert!(scanner.stat(&root, "proyecto/rust/target/debug/app").is_none());
    assert!(scanner.scan(&root, Some("proyecto/web/node_modules"), &[]).is_empty());
    assert_eq!(scanner.scan(&root, Some("proyecto/rust"), &[]).len(), 1);
}
