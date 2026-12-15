//! Vault-wide recovery kit confirmation and deletion of superseded
//! headers, on the fake cloud.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use parking_lot::Mutex;
use serde_json::Value;

use bento_adapters::security::VaultCrypto;
use bento_application::vault::{RECOVERY_KIT_SAVED_KEY, VaultStatePort};
use bento_domain::security::RecoveryWrap;
use bento_domain::sync::SyncMessageKind;
use bento_domain::vault::{VaultHeader, VaultLayout};

use crate::support::{VaultDevice, last_group, make_vault_device};

/// A creates the vault; B joins through a pairing grant (no recovery code involved).
async fn two_devices(root: &Path) -> (VaultDevice, VaultDevice, String) {
    let cloud_dir = root.join("cloud");
    let first = make_vault_device(root, &cloud_dir, "desk");
    first.sign_in().await;
    let code = first.vault.create().await.unwrap().recovery_code;
    let second = make_vault_device(root, &cloud_dir, "laptop");
    second.sign_in().await;
    let context = first.vault.require().await.unwrap();
    second.vault.install(&context.layout, &context.keyring).await.unwrap();
    (first, second, code)
}

async fn saved(device: &VaultDevice) -> bool {
    device.vault.invalidate(); // other devices' header changes are picked up after a short cache
    device.vault.status().await.unwrap().recovery_kit_saved
}

fn header_messages(device: &VaultDevice, layout: &VaultLayout) -> Vec<(i64, String)> {
    let (_, messages) = device.cloud().read_chat(layout.sync_channel_id, None).unwrap();
    messages
        .into_iter()
        .filter(|message| message.media.is_none())
        .filter_map(|message| {
            let text = message.text?;
            (SyncMessageKind::from_text(&text) == Some(SyncMessageKind::Header)).then_some((message.id, text))
        })
        .collect()
}

#[tokio::test]
async fn confirming_the_kit_on_one_device_clears_the_reminder_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second, code) = two_devices(tmp.path()).await;
    assert!(!saved(&first).await);
    assert!(!saved(&second).await);

    first.vault.confirm_recovery_kit(&last_group(&code)).await.unwrap();

    assert!(saved(&first).await);
    assert!(saved(&second).await);
    let header = second.vault.read_header().await.unwrap().unwrap();
    assert!(header.recovery.confirmed_at.is_some());

    // A new code (rotation; device removal works the same way) starts unconfirmed on every device.
    let new_code = first.vault.rotate_recovery_code().await.unwrap();
    assert!(!first.vault.status().await.unwrap().recovery_kit_saved);
    assert!(!saved(&second).await);
    first.vault.confirm_recovery_kit(&last_group(&new_code)).await.unwrap();
    assert!(saved(&second).await);
}

#[tokio::test]
async fn a_confirmation_never_marks_a_code_rotated_elsewhere() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second, code) = two_devices(tmp.path()).await;
    second.vault.rotate_recovery_code().await.unwrap();

    // The first device still holds the check of the code it showed, which no longer opens the vault.
    first.vault.confirm_recovery_kit(&last_group(&code)).await.unwrap();

    assert!(!saved(&first).await);
    assert!(!saved(&second).await);
}

#[tokio::test]
async fn unlocking_with_the_code_proves_the_kit_was_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let cloud_dir = tmp.path().join("cloud");
    let first = make_vault_device(tmp.path(), &cloud_dir, "desk");
    first.sign_in().await;
    let code = first.vault.create().await.unwrap().recovery_code;
    let fresh = make_vault_device(tmp.path(), &cloud_dir, "fresh");
    fresh.sign_in().await;

    assert!(fresh.vault.unlock(&code).await.unwrap().recovery_kit_saved);
    assert!(saved(&first).await);
}

#[tokio::test]
async fn the_local_flag_answers_when_the_header_cannot_be_read() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, _, code) = two_devices(tmp.path()).await;
    first.vault.confirm_recovery_kit(&last_group(&code)).await.unwrap();
    assert_eq!(
        first.state.get_value(RECOVERY_KIT_SAVED_KEY).await.unwrap().as_deref(),
        Some("1")
    );

    first.hooks().header_offline = true;
    assert!(saved(&first).await);
    first.state.set_value(RECOVERY_KIT_SAVED_KEY, "0").await.unwrap();
    assert!(!saved(&first).await);
}

#[test]
fn confirmed_at_is_mac_covered_and_optional_on_the_wire() {
    let crypto = VaultCrypto::default();
    let keyring = crypto.generate_keyring("vlt_header").unwrap();
    let layout = VaultLayout {
        vault_id: "vlt_header".to_string(),
        files_channel_id: -1001,
        sync_channel_id: -1002,
        inbox_channel_id: -1003,
    };
    let unsigned = VaultHeader {
        vault_id: "vlt_header".to_string(),
        created_at: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(),
        layout,
        current_epoch: 1,
        recovery: RecoveryWrap {
            alg: "hkdf-aesgcm-v1".to_string(),
            nonce: "bm9uY2U".to_string(),
            wrapped_keyring: "d3JhcHBlZA".to_string(),
            confirmed_at: None,
        },
        snapshot: None,
        mac: None,
    };
    // Headers without the field serialize exactly as before it existed, so their MACs still verify.
    let canonical: Value = serde_json::from_slice(&unsigned.canonical_unsigned_bytes()).unwrap();
    assert!(canonical["recovery"].get("confirmed_at").is_none());
    let mut signed = unsigned.clone();
    signed.recovery.confirmed_at = Some(Utc.with_ymd_and_hms(2026, 10, 2, 0, 0, 0).unwrap());
    signed.mac = Some(crypto.header_mac(&keyring, &signed.canonical_unsigned_bytes()).unwrap());

    let parsed = VaultHeader::from_json(&signed.to_json()).unwrap();
    assert_eq!(parsed, signed);
    assert_eq!(
        parsed.recovery.confirmed_at,
        Some(Utc.with_ymd_and_hms(2026, 10, 2, 0, 0, 0).unwrap())
    );
    assert!(crypto.verify_header_mac(&keyring, &parsed.canonical_unsigned_bytes(), parsed.mac.as_deref()));
    let mut stripped = parsed.clone();
    stripped.recovery.confirmed_at = None;
    assert!(!crypto.verify_header_mac(&keyring, &stripped.canonical_unsigned_bytes(), parsed.mac.as_deref()));
}

#[tokio::test]
async fn rotation_leaves_no_header_the_old_code_can_open() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second, old_code) = two_devices(tmp.path()).await;
    let layout = first.vault.require().await.unwrap().layout;
    first.vault.confirm_recovery_kit(&last_group(&old_code)).await.unwrap();
    // A no-op: nothing posted.
    second
        .vault
        .update_header(&|mut header: VaultHeader| {
            header.snapshot = None;
            header
        })
        .await
        .unwrap();
    assert_eq!(header_messages(&first, &layout).len(), 1);

    let new_code = first.vault.rotate_recovery_code().await.unwrap();

    // No wait for the background catch-up: the header just replaced is deleted before the rotation returns.
    let headers = header_messages(&first, &layout);
    let pinned = first
        .cloud()
        .chat(layout.sync_channel_id, None)
        .unwrap()
        .pinned_message_id;
    assert_eq!(
        headers.iter().map(|(id, _)| Some(*id)).collect::<Vec<_>>(),
        vec![pinned]
    );
    let old = first.crypto.normalize_recovery_code(&old_code).unwrap();
    for (_, text) in headers {
        let header = VaultHeader::from_json(&text).unwrap();
        let error = first
            .crypto
            .unwrap_with_recovery(&header.recovery, &old, &header.vault_id)
            .unwrap_err();
        assert!(
            ["recovery_code_invalid", "integrity_failed"].contains(&error.code.as_str()),
            "{}",
            error.code
        );
        first
            .crypto
            .unwrap_with_recovery(&header.recovery, &new_code, &header.vault_id)
            .unwrap();
    }
}

#[derive(Clone, Default)]
struct Records(Arc<Mutex<Vec<u8>>>);

impl Write for Records {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Records {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock()).into_owned()
    }
}

#[tokio::test]
async fn header_cleanup_is_best_effort_and_catches_up_later() {
    let records = Records::default();
    let writer = records.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("bento_application::vault=trace"))
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let tmp = tempfile::tempdir().unwrap();
    let (first, second, code) = two_devices(tmp.path()).await;
    let layout = first.vault.require().await.unwrap().layout;

    first.hooks().fail_delete_sync = true;
    let rotated_code = first.vault.rotate_recovery_code().await.unwrap();
    first.vault.settle_header_cleanup().await;
    assert_eq!(header_messages(&first, &layout).len(), 2);
    let logged = records.text();
    assert!(logged.contains("superseded vault header"), "{logged}");
    assert!(!logged.contains(&code));
    assert!(!logged.contains(&rotated_code));
    assert!(!logged.contains(&layout.vault_id));

    // The next header update (any device) deletes what the failed cleanup left behind.
    first.hooks().fail_delete_sync = false;
    second.vault.rotate_recovery_code().await.unwrap();
    // The header it replaced goes at once; the older leftover goes in the background catch-up.
    second.vault.settle_header_cleanup().await;
    let newest = second
        .cloud()
        .chat(layout.sync_channel_id, None)
        .unwrap()
        .pinned_message_id;
    assert_eq!(
        header_messages(&first, &layout)
            .iter()
            .map(|(id, _)| Some(*id))
            .collect::<Vec<_>>(),
        vec![newest]
    );
}
