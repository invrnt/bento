//! The connection-free parts of the MTProto session (floods and transfers): the session never builds (or connects)
//! a client without a stored session, `forget` drops the stored session, bounded short requests time out as
//! `telegram_network` and the next call works, and known input peers are answered from the cache.

use std::time::Duration;

use grammers_tl_types as tl;

use bento_adapters::telegram_mtproto::client::MtprotoClient;
use bento_adapters::telegram_mtproto::errors::{MtprotoError, to_domain_error};
use bento_domain::errors::TELEGRAM_NETWORK;
use bento_ports::key_store::{KeyStorePort, TELEGRAM_SESSION};

use crate::support::{options, world};

#[tokio::test]
async fn account_without_a_stored_session_never_touches_the_network() {
    // A first launch asks for the vault status before anyone signed in: it must not wait on Telegram's DCs.
    let w = world();
    assert!(w.session.account().await.unwrap().is_none());
    assert!(!w.session.has_stored_session().await.unwrap());
    assert_eq!(w.factory.built_count(), 0, "no client was built, so nothing connected");

    // A blank stored value is no session either.
    w.store.put(TELEGRAM_SESSION, b"  ").await.unwrap();
    assert!(w.session.account().await.unwrap().is_none());
    assert_eq!(w.factory.built_count(), 0);

    w.store.put(TELEGRAM_SESSION, b"1stored").await.unwrap();
    assert!(w.session.has_stored_session().await.unwrap());
}

#[tokio::test]
async fn forget_drops_the_stored_session() {
    let w = world();
    w.store.put(TELEGRAM_SESSION, b"1stored-session").await.unwrap();
    w.session.forget().await.unwrap();
    assert!(w.store.get(TELEGRAM_SESSION).await.unwrap().is_none());
    assert!(w.session.account().await.unwrap().is_none());
    assert_eq!(w.factory.built_count(), 0);
}

#[tokio::test]
async fn a_lost_short_answer_times_out_as_a_network_error_and_the_next_call_works() {
    let w = world();
    w.session.set_short_request_timeout_seconds(0.05);
    assert_eq!(w.session.short_request_timeout_seconds(), 0.05);

    let started = std::time::Instant::now();
    let hung = w
        .session
        .bounded(std::future::pending::<Result<(), MtprotoError>>())
        .await;
    assert!(matches!(hung, Err(MtprotoError::Timeout)));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(to_domain_error(&hung.unwrap_err()).code, TELEGRAM_NETWORK);

    let answered = w.session.bounded(async { Ok::<_, MtprotoError>(7) }).await;
    assert_eq!(answered.unwrap(), 7);
}

#[tokio::test]
async fn known_input_peers_are_answered_without_walking_the_dialogs() {
    let w = world();
    let client = MtprotoClient::new("", options()).unwrap();
    let peer: tl::enums::InputPeer = tl::types::InputPeerChannel {
        channel_id: 1234,
        access_hash: 99,
    }
    .into();
    w.session.remember_peer(-1_000_000_001_234, peer.clone());

    let resolved = w.session.input_peer(&client, -1_000_000_001_234).await.unwrap();

    assert_eq!(resolved, peer);
    assert!(!client.is_connected());
}
