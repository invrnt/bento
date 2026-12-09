//! Two people on one fake Telegram cloud: each instance's QR signs in to its own person's account.
//!
//! Two API processes, no worker, a few seconds: runs by
//! default.

mod e2e_support;

use e2e_support::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_person_signs_in_to_their_own_account() {
    let root = tempfile::tempdir().unwrap();
    let world = World::new(root.path(), "");
    let mut ana = world.person_device("ana", "laptop");
    ana.start(false).await;
    let mut carlos = world.person_device("carlos", "laptop");
    carlos.start(false).await;
    assert_eq!(ana.root, world.root.join("ana").join("laptop"));
    assert_eq!(carlos.name, "carlos-laptop");

    ana.sign_in_with_qr().await;
    carlos.sign_in_with_qr().await;

    let ana_status = ana.get("/account").await;
    let carlos_status = carlos.get("/account").await;
    let (ana_account, carlos_account) = (&ana_status["account"], &carlos_status["account"]);
    assert_eq!(
        (ana_account["user_id"].as_i64(), ana_account["display_name"].as_str()),
        (Some(777000001), Some("Ana Demo"))
    );
    assert_eq!(
        (
            carlos_account["user_id"].as_i64(),
            carlos_account["display_name"].as_str()
        ),
        (Some(777000002), Some("Carlos Ruiz"))
    );
}
