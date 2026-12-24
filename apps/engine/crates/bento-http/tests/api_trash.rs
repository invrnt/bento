mod common;

use common::{App, create_vault, original_ref, real_settings, remote_parts_exist, serial, sign_in, upload_originals};
use serde_json::json;

#[tokio::test]
async fn delete_moves_to_trash_and_the_trash_id_restores_or_purges() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let cloud = dir.path().join("cloud");
    let settings = real_settings(&dir.path().join("data"), &cloud);
    let app = App::new(settings.clone());
    sign_in(&app).await;
    create_vault(&app).await;

    let mut content = b"\xff\xd8\xff".to_vec();
    content.extend_from_slice(&[b'x'; 64]);
    let asset = app.upload("foto.jpg", &content, "image/jpeg").await;
    let asset_id = asset["id"].as_str().unwrap().to_string();
    let folder = app
        .post_json("/api/drive/folders", json!({"name": "Viejos"}))
        .await
        .json();
    let folder_id = folder["id"].as_str().unwrap().to_string();
    upload_originals(&settings, &[&asset_id]).await;
    let reference = original_ref(&settings, &asset_id).await.unwrap();
    assert!(!reference.parts.is_empty() && remote_parts_exist(&cloud, &reference).iter().all(|exists| *exists));

    app.delete(&format!("/api/assets/{asset_id}")).await.expect(200);
    app.delete(&format!("/api/drive/folders/{folder_id}")).await.expect(200);
    let listing = app.get("/api/trash").await.expect(200);
    assert_eq!(listing["next_cursor"], json!(null));
    let items = common::items(&listing);
    let mut ids: Vec<&str> = items.iter().map(|item| item["id"].as_str().unwrap()).collect();
    ids.sort();
    let mut expected = vec![asset_id.as_str(), folder_id.as_str()];
    expected.sort();
    assert_eq!(ids, expected);
    let asset_item = items.iter().find(|item| item["id"] == asset_id.as_str()).unwrap();
    let folder_item = items.iter().find(|item| item["id"] == folder_id.as_str()).unwrap();
    assert_eq!(asset_item["type"], "asset");
    assert_eq!(asset_item["name"], "foto.jpg");
    assert_eq!(asset_item["thumbnail_url"], json!(null)); // no thumbnail generated in this test
    assert_eq!(
        *folder_item,
        json!({
            "id": folder_id,
            "type": "folder",
            "name": "Viejos",
            "size_bytes": 0,
            "deleted_at": folder_item["deleted_at"],
            "purge_at": folder_item["purge_at"],
            "thumbnail_url": null,
            "space_id": "personal",
        })
    );
    let page = app
        .call("GET", "/api/trash")
        .query(&[("limit", "1")])
        .send()
        .await
        .expect(200);
    assert_eq!(page["next_cursor"], "1");

    let restored = app
        .post_json("/api/trash/restore", json!({"ids": [asset_id]}))
        .await
        .expect(200);
    assert_eq!(restored, json!({"restored": 1}));
    app.get(&format!("/api/assets/{asset_id}")).await.expect(200);

    app.delete(&format!("/api/assets/{asset_id}")).await;
    let purged = app
        .post_json("/api/trash/purge", json!({"ids": [asset_id]}))
        .await
        .expect(200);
    assert_eq!(purged, json!({"purged": 1, "deferred": [], "kept": 0}));
    assert!(
        !remote_parts_exist(&cloud, &reference).iter().any(|exists| *exists),
        "the purge deleted the original from the vault"
    );
    assert_eq!(app.get(&format!("/api/assets/{asset_id}/content")).await.code(), 404);
    assert_eq!(
        app.post("/api/trash/empty").await.expect(200),
        json!({"purged": 1, "deferred": [], "kept": 0})
    );
    assert_eq!(
        app.get("/api/trash").await.expect(200),
        json!({"items": [], "next_cursor": null})
    );
}
