//! `backup_suggestions_list_existing_folders`.
//!
//! The app's suggestions adapter reads the process `HOME` (it is pointed at a
//! fake home through `HOME`), so this test has a binary of its own and changes the process
//! environment before anything else runs.

mod common;

use serde_json::json;

use common::{App, migrated_local_settings, serial};

/// Points `HOME` (`USERPROFILE` on Windows) at `home` and drops `XDG_CONFIG_HOME` and `OneDrive`. Sound here: this binary
/// has a single test, which calls it before any other thread of the test reads the environment.
#[allow(unsafe_code)]
fn use_home(home: &std::path::Path) {
    unsafe {
        std::env::set_var("HOME", home);
        std::env::set_var("USERPROFILE", home);
        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::remove_var("OneDrive");
    }
}

#[tokio::test]
async fn backup_suggestions_list_existing_folders() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    use_home(&home);
    let _serial = serial();
    let client = App::new(migrated_local_settings(&dir.path().join("data")));

    let documents = std::fs::canonicalize(home.join("Documents")).unwrap();
    assert_eq!(
        client.get("/api/backup/suggestions").await.expect(200),
        json!({"items": [{
            "path": documents.to_string_lossy(),
            "label": "Documents",
            "kind": "documents",
            "bucket_id": null,
            "bucket_kind": null,
            "count": null,
            "size_bytes": null,
            "recommended": false,
            "is_new": false,
        }]})
    );
    assert_eq!(
        client.post("/api/backup/suggestions/ack").await.expect(200),
        json!({"acknowledged": 0})
    );
}
