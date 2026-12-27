//! `/api/telemetry`: test and debug builds never send, and the controls say why.

mod common;

use common::{App, local_settings, serial};
use serde_json::json;

#[tokio::test]
async fn debug_builds_keep_statistics_off_and_locked() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(local_settings(&dir.path().join("data")));

    let status = app.get("/api/telemetry").await.expect(200);
    assert_eq!(status["level"], "off");
    assert_eq!(status["locked"], true);
    assert_eq!(status["install"], json!(null));
    assert_eq!(status["sent"], json!([]));
    assert_eq!(status["pending"], json!([]));

    app.put_json("/api/telemetry", json!({"level": "loud"}))
        .await
        .expect(422);
    let refused = app
        .put_json("/api/telemetry", json!({"level": "minimal"}))
        .await
        .expect(400);
    assert_eq!(refused["error"]["code"], "telemetry_locked");

    app.post("/api/telemetry/reset").await.expect(200);
    app.post("/api/telemetry/forget").await.expect(200);
    assert!(!dir.path().join("data").join("telemetry.json").exists());
}
