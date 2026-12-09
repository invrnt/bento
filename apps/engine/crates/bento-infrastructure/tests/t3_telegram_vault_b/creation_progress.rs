//! `VaultService::create` reports each compartment while it runs
//! (onboarding polls `GET /vault`).

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use bento_domain::errors::DomainError;
use bento_domain::vault::{VaultChannelRole, VaultCreationProgress, VaultCreationState, VaultState};
use bento_ports::telegram::OnChannel;

use crate::support::make_vault_device;

fn steps(progress: &VaultCreationProgress) -> HashMap<String, String> {
    progress
        .steps
        .iter()
        .map(|(step, state)| (step.as_str().to_string(), state.as_str().to_string()))
        .collect()
}

#[tokio::test]
async fn status_reports_the_steps_while_create_runs_and_after_a_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    device.sign_in().await;
    let seen: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
    let vault = device.vault.clone();
    let recorded = seen.clone();
    device.hooks().create_vault = Some(Arc::new(move |inner, vault_id, on_channel| {
        let vault = vault.clone();
        let recorded = recorded.clone();
        Box::pin(async move {
            let original = on_channel.unwrap();
            let observer = vault.clone();
            let report: OnChannel = Arc::new(move |role: VaultChannelRole| {
                original(role);
                // Answered from memory while create runs: ready at once, nothing to drive.
                let status = futures::executor::block_on(observer.status()).unwrap();
                recorded.lock().push(steps(status.creation.as_ref().unwrap()));
            });
            let layout = inner.create_vault(&vault_id, Some(report)).await?;
            let mid = vault.status().await.unwrap();
            assert_eq!(mid.state, VaultState::NoVault);
            assert_eq!(mid.creation.unwrap().state, VaultCreationState::Running);
            Ok(layout)
        })
    }));

    let created = device.vault.create().await.unwrap();

    assert_eq!(created.status.creation.unwrap().state, VaultCreationState::Done);
    let seen = seen.lock().clone();
    assert_eq!(seen[0]["files"], "done");
    assert_eq!(seen[0]["sync"], "running");
    assert_eq!(seen.last().unwrap()["inbox"], "done");
    assert_eq!(seen.last().unwrap()["header"], "running");
    assert_eq!(
        device.vault.status().await.unwrap().creation.unwrap().state,
        VaultCreationState::Done
    );

    let second = make_vault_device(tmp.path(), &tmp.path().join("cloud-2"), "laptop");
    second.sign_in().await;
    second.hooks().create_vault = Some(Arc::new(|_inner, _vault_id, on_channel| {
        Box::pin(async move {
            on_channel.unwrap()(VaultChannelRole::Files);
            Err(DomainError::simple("telegram_network", "Telegram could not be reached"))
        })
    }));
    assert!(second.vault.create().await.is_err());
    let failed = second.vault.status().await.unwrap().creation.unwrap();
    assert_eq!(failed.state, VaultCreationState::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("telegram_network"));
    assert_eq!(steps(&failed)["sync"], "failed");
}
