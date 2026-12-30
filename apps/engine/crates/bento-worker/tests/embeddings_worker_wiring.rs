//! Live smart search wiring of the worker: a worker that
//! follows the smart search status owns an idle runtime even when it starts with smart search off; workers pinned
//! elsewhere keep their wiring. The live `embeddings_provider` reader cases are in
//! `bento-infrastructure/tests/embeddings_live_wiring.rs`.

use std::collections::HashMap;
use std::path::Path;

use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::embedding_setup::EmbeddingProvider;
use bento_infrastructure::settings::{Settings, live_embeddings_provider, load_effective_settings_with};
use bento_ports::providers::EmbeddingProviderPort;
use bento_worker::main_module::_worker_embedding;

fn settings(dir: &Path, provider: &str) -> Settings {
    Settings {
        data_dir: dir.join("data").display().to_string(),
        storage_backend: "local".to_string(),
        embeddings_provider: provider.to_string(),
        ..Settings::default()
    }
}

#[tokio::test]
async fn a_worker_started_with_smart_search_off_still_owns_an_idle_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path(), "disabled");
    run_migrations(&settings).unwrap();

    let embedding = _worker_embedding(&settings);

    let runtime = embedding.runtime.clone().expect("an idle runtime");
    let EmbeddingProvider::LlamaCpp(provider) = &embedding.provider else {
        panic!("the worker is wired as managed");
    };
    // Status `off`: nothing to serve, so embedding jobs are no-ops and no server starts.
    assert!(!provider.is_enabled().await.unwrap());
    assert!(runtime.tick().await.is_ok());
    assert!(runtime.current_endpoint().is_none());
}

#[test]
fn workers_pinned_elsewhere_keep_their_wiring() {
    let dir = tempfile::tempdir().unwrap();
    let mock = settings(&dir.path().join("mock"), "mock");
    assert!(_worker_embedding(&mock).runtime.is_none());
}

#[test]
fn a_phone_follows_the_status_with_the_model_in_process() {
    let dir = tempfile::tempdir().unwrap();
    let android = Settings {
        platform: "android".to_string(),
        ..settings(&dir.path().join("android"), "disabled")
    };
    let runtime = _worker_embedding(&android).runtime.clone().expect("managed on a phone");
    // Nothing is served while the status is `off`; the endpoint it would publish is in process, not a server.
    assert!(runtime.current_endpoint().is_none());
    assert!(matches!(
        bento_infrastructure::embedding_setup::build_runtime(&android, None),
        bento_infrastructure::embedding_setup::EmbeddingRuntime::InProcess(_)
    ));
}

#[test]
fn an_environment_lock_on_disabled_keeps_the_worker_off() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data").display().to_string();
    let environ = HashMap::from([
        ("EMBEDDINGS_PROVIDER".to_string(), "disabled".to_string()),
        ("DATA_DIR".to_string(), data_dir.clone()),
    ]);
    let base = Settings {
        data_dir,
        ..Settings::default()
    };
    let settings = load_effective_settings_with(Some(base), Some(&environ), None, &HashMap::new()).unwrap();

    assert!(_worker_embedding(&settings).runtime.is_none());
    assert_eq!(live_embeddings_provider(&settings)(), "disabled");
}
