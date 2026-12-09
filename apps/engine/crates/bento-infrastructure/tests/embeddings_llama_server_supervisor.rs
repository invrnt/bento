//! The smart search supervisor stops the server when smart search is turned off:
//! the supervisor over a real
//! `LlamaServerProcess` child (this test binary serving as the fake llama-server).
//!
//! Lives in `bento-infrastructure` because it needs both `bento-adapters` and `bento-application`.

#[path = "../../bento-adapters/src/runtime/fake_llama_server.rs"]
mod fake_llama_server;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_adapters::runtime::llama_server_process::{BackoffSleep, LlamaServerProcess, LlamaServerProcessOptions};
use bento_application::smart_search::runtime::{
    RuntimeTarget, RuntimeTargetSourcePort, SmartSearchRuntimeService, SmartSearchRuntimeServiceOptions,
    endpoint_file_path,
};
use bento_domain::errors::DomainError;
use futures::future::BoxFuture;
use parking_lot::Mutex;

struct Targets {
    current: Mutex<Option<RuntimeTarget>>,
}

#[async_trait]
impl RuntimeTargetSourcePort for Targets {
    async fn target(&self) -> Result<Option<RuntimeTarget>, DomainError> {
        Ok(self.current.lock().clone())
    }
}

fn weights_with(dir: &Path) -> PathBuf {
    let weights = dir.join("embeddinggemma-2-Q8_0.gguf");
    std::fs::write(&weights, b"GGUF").unwrap();
    std::fs::write(format!("{}.fake.json", weights.display()), r#"{"dims": 768}"#).unwrap();
    weights
}

fn embedder_files(run_dir: &Path) -> usize {
    std::fs::read_dir(run_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("embedder-"))
        .count()
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_stops_the_server_when_smart_search_is_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    // Short, so the Unix socket lives in the run dir like in a real profile.
    let run_dir = tempfile::Builder::new()
        .prefix("bento-run-")
        .tempdir_in("/tmp")
        .unwrap();
    let weights = weights_with(dir.path());
    let (binary, prefix) = fake_llama_server::launcher(dir.path());
    let no_sleep: BackoffSleep = Arc::new(|_| Box::pin(async {}) as BoxFuture<'static, ()>);
    let runtime = Arc::new(
        LlamaServerProcess::new(
            run_dir.path(),
            Some(binary),
            2,
            LlamaServerProcessOptions {
                command_prefix: prefix,
                backoff_sleep: no_sleep,
                startup_timeout_seconds: 20.0,
                poll_interval_seconds: 0.02,
                stop_timeout_seconds: 5.0,
                environ: Some(HashMap::from([(
                    "PATH".to_string(),
                    std::env::var("PATH").unwrap_or_default(),
                )])),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let spec = bento_infrastructure::models::packaged_model_catalog()
        .unwrap()
        .default();
    let targets = Arc::new(Targets {
        current: Mutex::new(Some(RuntimeTarget {
            space: spec.space(None, false).unwrap(),
            spec,
            weights,
        })),
    });
    let service = SmartSearchRuntimeService::new(
        runtime.clone(),
        targets.clone(),
        endpoint_file_path(&dir.path().join("data")),
        SmartSearchRuntimeServiceOptions::default(),
    );

    assert!(service.tick().await.is_ok());
    assert!(runtime.pid().is_some());
    assert!(service.endpoint_file().exists());

    *targets.current.lock() = None;
    assert!(service.tick().await.is_ok());

    assert!(runtime.pid().is_none() && runtime.endpoint().is_none());
    assert!(!service.endpoint_file().exists());
    assert_eq!(embedder_files(run_dir.path()), 0);
}
