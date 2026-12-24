//! A device that keeps producing ops (a running photo backup) still pulls other devices' changes.
//!

mod sync_support;

use bento_application::drive::CreateFolderCommand;
use bento_application::sync::SyncPolicy;
use sync_support::*;

fn folder(name: &str) -> CreateFolderCommand {
    CreateFolderCommand {
        name: name.into(),
        parent_id: None,
        space_id: None,
    }
}

#[tokio::test]
async fn a_budgeted_flush_leaves_the_rest_due_so_the_pull_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let policy = SyncPolicy {
        max_batch_ops: 2,
        ..test_policy()
    };
    let (laptop, _desktop, phone) = make_trio_with(tmp.path(), &clock, policy).await;

    for index in 0..6 {
        phone
            .drive()
            .create_folder(folder(&format!("Respaldo {index}")))
            .await
            .unwrap();
    }
    laptop.drive().create_folder(folder("Universidad")).await.unwrap();
    laptop.push().await;

    let context = phone.engine.prepare(phone.context().await).await.unwrap();
    let published = phone.engine.flush(&context, true, Some(0.0)).await.unwrap();
    assert!(
        0 < published && published < 6,
        "one round, then the budget is spent: {published}"
    );
    phone.engine.pull(context).await.unwrap();
    assert!(folder_names(&phone).values().any(|name| name == "Universidad"));

    assert_eq!(
        phone.push().await,
        6 - published,
        "the rest publishes on the next cycle"
    );
}
