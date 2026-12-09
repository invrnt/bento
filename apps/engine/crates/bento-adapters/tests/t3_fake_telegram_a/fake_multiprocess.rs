//! Several devices sharing one fake-cloud directory.
//!
//! Every device runs on its own OS thread with its own tokio runtime, its own key
//! store and its own `FakeTelegramCloud` handle over the shared directory, so they only meet through the files (and
//! the cloud's cross-process file lock), as separate processes would.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bento_domain::sync::SyncMessageKind;
use bento_domain::vault::VaultLayout;

use crate::support::{cloud, make_device, sign_in};

const VAULT_ID: &str = "vlt_shared";
const POSTS: usize = 15;

struct SyncOutcome {
    name: String,
    layout: VaultLayout,
    own_ids: Vec<i64>,
    seen: Vec<String>,
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

async fn sync_device(directory: PathBuf, name: String, peer: String, posts: usize) -> SyncOutcome {
    let device = make_device(&directory, None, &name, |options| options.poll_interval_seconds = 0.05);
    sign_in(&device).await;
    let layout = device.transport.create_vault(VAULT_ID, None).await.unwrap();
    let mut own_ids = Vec::new();
    for index in 0..posts {
        let posted = device
            .transport
            .post_sync_document(&layout, SyncMessageKind::Batch, format!("{name}:{index}").as_bytes())
            .await
            .unwrap();
        own_ids.push(posted.message_id);
    }
    let mut seen = Vec::new();
    let mut cursor = 0;
    let deadline = Instant::now() + Duration::from_secs(30);
    while seen.len() < posts && Instant::now() < deadline {
        for item in device.transport.list_sync_messages(&layout, cursor, 100).await.unwrap() {
            cursor = item.message_id;
            let payload = device
                .transport
                .download_sync_document(&layout, item.message_id, None)
                .await
                .unwrap();
            let payload = String::from_utf8(payload).unwrap();
            if payload.starts_with(&format!("{peer}:")) {
                seen.push(payload);
            }
        }
        if seen.len() < posts {
            device.transport.wait_for_activity(&layout, 1.0).await.unwrap();
        }
    }
    SyncOutcome {
        name,
        layout,
        own_ids,
        seen,
    }
}

#[test]
fn two_device_processes_share_one_vault_and_see_each_others_sync_messages() {
    let directory = tempfile::tempdir().unwrap();
    let handles: Vec<_> = [("laptop", "desktop"), ("desktop", "laptop")]
        .into_iter()
        .map(|(name, peer)| {
            let root = directory.path().to_path_buf();
            std::thread::spawn(move || block_on(sync_device(root, name.to_owned(), peer.to_owned(), POSTS)))
        })
        .collect();
    let mut outcomes: Vec<SyncOutcome> = handles.into_iter().map(|handle| handle.join().unwrap()).collect();
    outcomes.sort_by(|left, right| left.name.cmp(&right.name));
    let (desktop, laptop) = (&outcomes[0], &outcomes[1]);

    assert_eq!(laptop.layout, desktop.layout);
    assert_eq!(
        laptop.seen,
        (0..POSTS).map(|index| format!("desktop:{index}")).collect::<Vec<_>>()
    );
    assert_eq!(
        desktop.seen,
        (0..POSTS).map(|index| format!("laptop:{index}")).collect::<Vec<_>>()
    );
    let mut message_ids: Vec<i64> = laptop.own_ids.iter().chain(&desktop.own_ids).copied().collect();
    message_ids.sort_unstable();
    let first = message_ids[0];
    assert_eq!(message_ids, (first..first + 2 * POSTS as i64).collect::<Vec<_>>());
    let mut sorted = laptop.own_ids.clone();
    sorted.sort_unstable();
    assert_eq!(laptop.own_ids, sorted);

    let layouts = block_on(async {
        let observer = make_device(directory.path(), None, "device", |_| {});
        sign_in(&observer).await;
        observer.transport.find_vaults().await.unwrap()
    });
    let vault_ids: Vec<&str> = layouts.iter().map(|layout| layout.vault_id.as_str()).collect();
    assert_eq!(vault_ids, vec![VAULT_ID]);
    let channels = cloud(directory.path(), None)
        .dialogs(None)
        .unwrap()
        .into_iter()
        .filter(|chat| chat.title.starts_with("Bento"))
        .count();
    assert_eq!(channels, 3);
}

struct GuestOutcome {
    authorized: bool,
    devices: Vec<String>,
    vaults: Vec<String>,
}

async fn guest_qr_login(directory: &Path, tokens: mpsc::Sender<Vec<u8>>) -> GuestOutcome {
    let device = make_device(directory, None, "guest", |options| options.manual_login = true);
    let mut status = device.account.start_qr_login().await.unwrap();
    tokens.send(status.qr_token.clone().unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !status.authorized() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        status = device.account.poll_login().await.unwrap();
    }
    if !status.authorized() {
        return GuestOutcome {
            authorized: false,
            devices: Vec::new(),
            vaults: Vec::new(),
        };
    }
    let mut devices: Vec<String> = device
        .account
        .list_authorizations()
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    devices.sort();
    let vaults = device
        .transport
        .find_vaults()
        .await
        .unwrap()
        .into_iter()
        .map(|layout| layout.vault_id)
        .collect();
    GuestOutcome {
        authorized: true,
        devices,
        vaults,
    }
}

#[test]
fn qr_login_in_another_process_is_approved_with_accept_login_token() {
    let directory = tempfile::tempdir().unwrap();
    let host = make_device(directory.path(), None, "host", |_| {});
    block_on(async {
        sign_in(&host).await;
        host.transport.create_vault("vlt_family", None).await.unwrap();
    });
    let (tokens, received) = mpsc::channel();
    let root = directory.path().to_path_buf();
    let guest = std::thread::spawn(move || block_on(guest_qr_login(&root, tokens)));

    let token = received.recv_timeout(Duration::from_secs(60)).unwrap();
    let accepted = block_on(host.account.accept_login_token(&token)).unwrap();
    let outcome = guest.join().unwrap();

    assert!(outcome.authorized);
    assert_eq!(outcome.devices, vec!["Pixel 8", "guest", "host"]);
    assert_eq!(outcome.vaults, vec!["vlt_family"]);
    assert_eq!(accepted.device_model.as_deref(), Some("guest"));
}
