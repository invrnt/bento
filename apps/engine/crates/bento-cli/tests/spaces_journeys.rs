//! What `e2e_spaces.rs` leaves out of journey S9 of shared spaces (`docs/design/shared-spaces.md`), across real
//! processes: a copy from someone's own library to the space, as the others get it. On Linux only, as the rest of them.
#![cfg(target_os = "linux")]

mod e2e_support;

use e2e_support::spaces::*;
use e2e_support::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s9_a_copy_for_the_family_leaves_the_file_in_both_places() {
    let root = tempfile::tempdir().unwrap();
    let world = World::new(root.path(), "");
    let ((ana, _), (carlos, _)) = tokio::join!(
        first_device(&world, "ana", "laptop"),
        first_device(&world, "carlos", "laptop")
    );
    let space = create_space(&ana, "Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;

    let content = unique_bytes("arepas");
    let own = add_to_space(&carlos, "personal", "arepas.txt", &content, "text/plain").await;
    let (_, copy) = transfer(&carlos, &own, &space, "copy").await;
    assert_ne!(copy, own);
    let seen = wait_for_asset(&ana, &copy).await;
    assert_eq!(
        (&seen["space_id"], &seen["filename"]),
        (&json!(space), &json!("arepas.txt"))
    );
    assert_eq!(added_by(&ana, &space, &copy).await, "Carlos Ruiz");
    assert_eq!(ana.download(&copy).await, content);
    assert!(ana.asset(&own).await.is_none(), "his own library is only his");

    // Each goes its own way: without the one in his library, the family's is still there.
    assert!(is_live(&carlos, &own) && is_live(&carlos, &copy));
    assert_eq!(carlos.asset(&own).await.unwrap()["space_id"], "personal");
    carlos.delete(&format!("/assets/{own}")).await;
    assert!(!is_live(&carlos, &own) && is_live(&carlos, &copy));
    assert_eq!(carlos.download(&copy).await, content);
    assert_eq!(ana.download(&copy).await, content);
}
