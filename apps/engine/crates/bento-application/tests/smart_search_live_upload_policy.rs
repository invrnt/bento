//! `test_the_upload_policy_follows_the_live_provider`: the upload policy follows the live smart search provider
//! status.

use std::sync::{Arc, Mutex};

use bento_application::ingestion::LiveIndexingPolicy;
use bento_application::ingestion::assets::IndexingPolicySourcePort;

#[test]
fn the_upload_policy_follows_the_live_provider() {
    let provider = Arc::new(Mutex::new("disabled".to_owned()));
    let reader = provider.clone();
    let policy = LiveIndexingPolicy {
        ocr_provider: Arc::new(|| "disabled".to_owned()),
        embeddings_provider: Arc::new(move || reader.lock().unwrap().clone()),
    };

    assert!(!policy.current().embeddings);
    *provider.lock().unwrap() = "managed".to_owned();
    assert!(policy.current().embeddings);
    assert!(!policy.current().ocr);
}
