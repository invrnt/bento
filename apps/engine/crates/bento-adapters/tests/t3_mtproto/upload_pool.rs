//! The extra upload connections: built from the stored session, shared while uploads hold them, closed when idle
//! or when the session changes. Clients connect lazily, so nothing here touches the network.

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
async fn uploads_share_extra_connections_on_the_stored_session() {
    let (factory, session) = session(4, Duration::from_secs(60)).await;
    let main = session.client().await.unwrap();
    assert_eq!(factory.built_count(), 1);

    let first = session.upload_clients(&main).await;
    assert_eq!(first.clients().len(), 4);
    assert!(first.clients()[0].same(&main));
    assert_eq!(factory.built_count(), 4);
    assert!(factory.built.lock().iter().all(|built| *built == stored_session()));

    // A second upload at the same time reuses the same extras.
    let second = session.upload_clients(&main).await;
    assert_eq!(factory.built_count(), 4);
    assert!(second.clients()[1].same(&first.clients()[1]));
}

#[tokio::test]
async fn idle_extras_close_and_are_rebuilt_on_the_next_upload() {
    let (factory, session) = session(3, Duration::from_millis(30)).await;
    let main = session.client().await.unwrap();
    let extra = {
        let held = session.upload_clients(&main).await;
        held.clients()[1].clone()
    };
    assert_eq!(factory.built_count(), 3);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!extra.is_connected());

    let again = session.upload_clients(&main).await;
    assert_eq!(again.clients().len(), 3);
    assert_eq!(factory.built_count(), 5);
    assert!(main.is_connected());
}

#[tokio::test]
async fn a_new_upload_before_the_idle_timeout_keeps_the_extras() {
    let (factory, session) = session(2, Duration::from_millis(80)).await;
    let main = session.client().await.unwrap();
    drop(session.upload_clients(&main).await);
    let held = session.upload_clients(&main).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(held.clients()[1].is_connected());
    assert_eq!(factory.built_count(), 2);
}

#[tokio::test]
async fn a_reload_closes_the_extras_and_one_connection_means_none() {
    let (_, session) = session(3, Duration::from_secs(60)).await;
    let main = session.client().await.unwrap();
    let held = session.upload_clients(&main).await;
    let extra = held.clients()[2].clone();
    session.reload().await;
    assert!(!extra.is_connected());

    let (factory, single) = session_alone().await;
    let main = single.client().await.unwrap();
    assert_eq!(single.upload_clients(&main).await.clients().len(), 1);
    assert_eq!(factory.built_count(), 1);
}

async fn session_alone() -> (Arc<RecordingFactory>, MtprotoSession) {
    session(1, Duration::from_secs(60)).await
}

#[tokio::test]
async fn a_client_that_is_no_longer_current_uploads_alone() {
    let (factory, session) = session(4, Duration::from_secs(60)).await;
    let main = session.client().await.unwrap();
    session.reload().await;
    assert_eq!(session.upload_clients(&main).await.clients().len(), 1);
    assert_eq!(factory.built_count(), 1);
}
