use crate::support::{ManualClock, cloud, make_device, sign_in};

#[tokio::test]
async fn injected_faults_fail_authorized_calls_of_every_instance_until_they_expire() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let first = make_device(directory.path(), Some(&clock), "a", |_| {});
    let second = make_device(directory.path(), Some(&clock), "b", |_| {});
    sign_in(&first).await;
    sign_in(&second).await;
    let layout = first.transport.create_vault("vlt_faults", None).await.unwrap();
    let cloud = cloud(directory.path(), Some(&clock));

    cloud.inject_fault("flood_wait", 42.5).unwrap();
    let flood = second.transport.list_sync_messages(&layout, 0, 100).await.unwrap_err();
    assert_eq!(flood.code, "telegram_flood_wait");
    assert_eq!(flood.retry_after_seconds(), Some(43));
    // Sign-in state stays readable.
    assert!(second.account.status().await.unwrap().authorized());

    clock.advance(43.0);
    assert_eq!(cloud.active_fault().unwrap(), None);
    assert!(
        second
            .transport
            .list_sync_messages(&layout, 0, 100)
            .await
            .unwrap()
            .is_empty()
    );

    cloud.inject_fault("network", 5.0).unwrap();
    let network = first.transport.find_vaults().await.unwrap_err();
    assert_eq!(network.code, "telegram_network");
    cloud.clear_fault().unwrap();
    let vault_ids: Vec<String> = first
        .transport
        .find_vaults()
        .await
        .unwrap()
        .into_iter()
        .map(|layout| layout.vault_id)
        .collect();
    assert_eq!(vault_ids, vec!["vlt_faults"]);

    let unknown = cloud.inject_fault("meteor", 1.0).unwrap_err();
    assert!(unknown.message.contains("Unknown fault kind"));
}
