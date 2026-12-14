//! Dedicated fast upload connections: built from the stored session's home DC endpoint, shared while uploads hold
//! them, closed when idle or when the session changes, and never touching the network until the first part is sent.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use bento_adapters::security::InMemoryKeyStore;
use bento_adapters::telegram_mtproto::session::MtprotoSession;
use bento_adapters::telegram_mtproto::session_string::{AUTH_KEY_BYTES, TelethonSession, encode_string_session};
use bento_ports::key_store::{KeyStorePort, TELEGRAM_SESSION};

use super::support::RecordingFactory;

fn stored_session() -> String {
    let mut auth_key = [0u8; AUTH_KEY_BYTES];
    for (index, byte) in auth_key.iter_mut().enumerate() {
        *byte = (index * 7 % 251) as u8;
    }
    encode_string_session(&TelethonSession {
        dc_id: 2,
        server_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 443,
        auth_key,
    })
}

async fn session(connections: usize, idle: Duration) -> (Arc<RecordingFactory>, MtprotoSession) {
    let factory = Arc::new(RecordingFactory::default());
    let store = Arc::new(InMemoryKeyStore::default());
    store.put(TELEGRAM_SESSION, stored_session().as_bytes()).await.unwrap();
    let key_store: Arc<dyn KeyStorePort> = store;
    let session =
        MtprotoSession::new(factory.clone(), key_store, None, None).with_upload_connections(connections, idle);
    (factory, session)
}

#[tokio::test]
async fn uploads_share_dedicated_connections_and_leave_main_free() {
    let (factory, session) = session(8, Duration::from_secs(60)).await;
    let main = session.client().await.unwrap();
    assert_eq!(factory.built_count(), 1);

    let first = session.upload_senders(&main).await;
    assert_eq!(first.senders().len(), 8);
    assert_eq!(first.dedicated().len(), 8);
    assert_eq!(
        factory.built_count(),
        1,
        "dedicated uploaders do not build extra full clients"
    );

    // Concurrent uploads reuse the same dedicated pool without racing to rebuild it.
    let second = session.upload_senders(&main).await;
    assert_eq!(second.dedicated().len(), 8);
    assert!(second.dedicated()[0].same(&first.dedicated()[0]));
    assert!(second.dedicated()[7].same(&first.dedicated()[7]));
}

#[tokio::test]
async fn idle_dedicated_connections_close_and_are_rebuilt_on_the_next_upload() {
    let (_factory, session) = session(4, Duration::from_millis(30)).await;
    let main = session.client().await.unwrap();
    let first_sender = {
        let held = session.upload_senders(&main).await;
        held.dedicated()[0].clone()
    };
    assert!(first_sender.is_alive());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!first_sender.is_alive());

    let again = session.upload_senders(&main).await;
    assert_eq!(again.dedicated().len(), 4);
    assert!(again.dedicated()[0].is_alive());
    assert!(!again.dedicated()[0].same(&first_sender));
    assert!(main.is_connected());
}

#[tokio::test]
async fn a_new_upload_before_the_idle_timeout_keeps_the_pool() {
    let (_factory, session) = session(3, Duration::from_millis(80)).await;
    let main = session.client().await.unwrap();
    let first = {
        let held = session.upload_senders(&main).await;
        held.dedicated()[0].clone()
    };
    let held = session.upload_senders(&main).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(held.dedicated()[0].is_alive());
    assert!(held.dedicated()[0].same(&first));
}

#[tokio::test]
async fn a_reload_closes_dedicated_connections_and_one_connection_uses_main_alone() {
    let (_, session) = session(4, Duration::from_secs(60)).await;
    let main = session.client().await.unwrap();
    let held = session.upload_senders(&main).await;
    let sender = held.dedicated()[2].clone();
    session.reload().await;
    tokio::task::yield_now().await;
    assert!(!sender.is_alive());

    let (factory, single) = session_alone().await;
    let main = single.client().await.unwrap();
    let alone = single.upload_senders(&main).await;
    assert_eq!(alone.senders().len(), 1);
    assert!(alone.dedicated().is_empty());
    assert_eq!(factory.built_count(), 1);
}

async fn session_alone() -> (Arc<RecordingFactory>, MtprotoSession) {
    session(1, Duration::from_secs(60)).await
}

#[tokio::test]
async fn a_client_that_is_no_longer_current_uploads_alone() {
    let (_factory, session) = session(4, Duration::from_secs(60)).await;
    let main = session.client().await.unwrap();
    session.reload().await;
    let fallback = session.upload_senders(&main).await;
    assert_eq!(fallback.senders().len(), 1);
    assert!(fallback.dedicated().is_empty());
}
