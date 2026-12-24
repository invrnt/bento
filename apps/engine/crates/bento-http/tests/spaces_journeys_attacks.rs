//! Journeys S4, S6 and S11 of shared spaces (`docs/design/shared-spaces.md`) against people whose client does whatever
//! they want: real batches and hellos, sealed and signed with keys they really hold, posted to the space's channel.
//! Every device that reads them is checked through the HTTP API.
//!
//! No worker runs: each pass is asked for, so nothing here waits.

mod common;

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use tempfile::TempDir;

use bento_adapters::security::space_crypto::SpaceCrypto;
use bento_domain::space_crypto::invite_grant_aad;
use bento_domain::space_invites::{InviteLink, SpaceGrantDocument};
use bento_domain::space_membership::MemberKeys;
use bento_domain::sync::{SyncEntity, SyncMessageKind, SyncOpKind, SyncOperation};
use bento_domain::sync_codec::b64url_encode;
use bento_ports::security::SpaceCryptoPort;
use common::journeys::{
    NO_DEVICE, Signer, another_device, asset_fields, hello_as, hello_with_other_keys, operation, settle_devices, share,
};
use common::people::{ANA, BETO, CARLOS, Person, admit, ask, link_of};
use common::serial;

/// What everyone sees of `space_id`; all `devices` must agree.
async fn agreed_library(devices: &[(&str, &Person)], space_id: &str) -> BTreeSet<String> {
    let (first, device) = devices[0];
    let library = device.library(space_id).await;
    for (name, device) in &devices[1..] {
        assert_eq!(device.library(space_id).await, library, "{name} against {first}");
    }
    library
}

// S4 -------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s4_nothing_a_removed_member_still_holds_counts_on_any_device() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, ana_code) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, carlos_code) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let (beto, beto_code) = Person::with_vault(dir.path(), "beto", BETO).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;
    admit(&ana, &beto, &space, BETO).await;
    let tablet = another_device(dir.path(), "ana-tablet", ANA, &ana, &ana_code).await;
    let phone = another_device(dir.path(), "carlos-phone", CARLOS, &carlos, &carlos_code).await;
    let hers = share(&ana, &space, "familia.txt", b"foto de familia").await;
    let his = share(&carlos, &space, "de-carlos.txt", b"algo de Carlos").await;
    let folder = ana
        .post("/drive/folders", json!({"name": "Recibos", "space_id": space}))
        .await
        .expect(200);
    let folder = folder["id"].as_str().unwrap();
    let everyone = [&ana, &tablet, &carlos, &phone, &beto];
    settle_devices(&everyone).await;
    for device in everyone {
        assert_eq!(device.member_ids(&space).await, [ANA, CARLOS, BETO]);
    }

    // While he is a member, a batch made by hand like the ones below counts.
    let old = carlos.signer(&space).await;
    let edit = |fields: Value| operation(NO_DEVICE, SyncEntity::Asset, &hers, SyncOpKind::Upsert, fields);
    let rename = edit(json!({"filename": "familia-2026.txt"}));
    carlos.post_forged(&space, &old, vec![rename]).await;
    settle_devices(&everyone).await;
    for device in everyone {
        let library = device.library(&space).await;
        assert!(
            library.iter().any(|item| item.contains("familia-2026.txt")),
            "{library:?}"
        );
    }

    let removal = ana
        .request("DELETE", &format!("/spaces/{space}/members/{CARLOS}"), None)
        .await
        .expect(200);
    assert_eq!(removal["telegram_removed"], true);
    settle_devices(&[&ana, &tablet, &beto]).await;
    let remaining = [("Ana's laptop", &ana), ("Ana's tablet", &tablet), ("Beto", &beto)];
    for (name, device) in remaining {
        assert_eq!(device.member_ids(&space).await, [ANA, BETO], "{name}");
        assert_eq!(device.signer(&space).await.keyring.current_epoch, 2, "{name}");
    }
    let before = agreed_library(&remaining, &space).await;
    assert_eq!(before.len(), 3, "{before:?}");

    // He cannot post any more, but Beto passes on what he makes, and even the new key of the space.
    let with_new_key = Signer {
        keyring: beto.signer(&space).await.keyring,
        ..old.clone()
    };
    let as_beto = Signer {
        user_id: BETO,
        ..with_new_key.clone()
    };
    for (signer, reason) in [
        (&old, "below_epoch_floor"),
        (&with_new_key, "member_removed"),
        (&as_beto, "signature"),
    ] {
        let purge = |entity, id: &str| operation(NO_DEVICE, entity, id, SyncOpKind::Purge, json!({}));
        let forged = vec![
            operation(
                NO_DEVICE,
                SyncEntity::Asset,
                "asset_forged",
                SyncOpKind::Upsert,
                asset_fields("falsa.txt"),
            ),
            edit(json!({"filename": "robada.txt"})),
            edit(json!({"deleted_at": "2026-01-01T00:00:00.000000Z"})),
            // What he added himself, which he could delete for good while he was a member.
            purge(SyncEntity::Asset, &his),
            purge(SyncEntity::Folder, folder),
        ];
        let message = beto.post_forged(&space, signer, forged).await;
        for (name, device) in remaining {
            device.pass().await;
            assert_eq!(
                device.last_skipped(&space).await,
                Some((message, reason.to_string())),
                "{name}"
            );
        }
        assert_eq!(agreed_library(&remaining, &space).await, before, "{reason}");
    }

    // A device that reads the whole channel later gets to the same.
    let late = another_device(dir.path(), "beto-tablet", BETO, &beto, &beto_code).await;
    settle_devices(&[&beto, &late]).await;
    assert_eq!(late.library(&space).await, before);
    assert_eq!(late.download(&his).await, b"algo de Carlos");

    // The others go on.
    let after = share(&beto, &space, "despues.txt", b"sin Carlos").await;
    settle_devices(&[&beto, &ana, &tablet, &late]).await;
    for device in [&ana, &tablet, &late] {
        assert_eq!(device.download(&after).await, b"sin Carlos");
    }

    // Both devices of Carlos lose the space and say so.
    let his_devices = [("Carlos's laptop", &carlos), ("Carlos's phone", &phone)];
    for _ in 0..3 {
        for (_, device) in his_devices {
            device.age_refusals(&space);
            device.pass().await;
        }
    }
    for (name, device) in his_devices {
        let listed = device.listed(&space).await.expect("an ended space stays listed");
        assert_eq!(listed["state"], "removed", "{name}");
        let notices = device.attention("space_removed").await;
        assert_eq!(notices.len(), 1, "{name}: {notices:?}");
        assert_eq!(notices[0]["params"]["name"], "Familia", "{name}");
        for asset_id in [&hers, &his, &after] {
            assert_eq!(device.get(&format!("/assets/{asset_id}")).await.code(), 404, "{name}");
        }
        assert_eq!(device.leftovers(&space).await, Vec::<String>::new(), "{name}");
    }
}

// S6 -------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s6_a_forged_purge_deletes_only_what_its_signer_added() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, ana_code) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, carlos_code) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let (beto, _) = Person::with_vault(dir.path(), "beto", BETO).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;
    admit(&ana, &beto, &space, BETO).await;
    let tablet = another_device(dir.path(), "ana-tablet", ANA, &ana, &ana_code).await;
    let phone = another_device(dir.path(), "carlos-phone", CARLOS, &carlos, &carlos_code).await;
    let devices = [
        ("Ana's laptop", &ana),
        ("Ana's tablet", &tablet),
        ("Beto", &beto),
        ("Carlos's laptop", &carlos),
        ("Carlos's phone", &phone),
    ];
    let everyone = devices.map(|(_, device)| device);

    let live = share(&ana, &space, "viva.txt", b"de Ana").await;
    let trashed = share(&ana, &space, "papelera.txt", b"de Ana, en la papelera").await;
    let betos = share(&beto, &space, "de-beto.txt", b"de Beto").await;
    let own = share(&carlos, &space, "suya.txt", b"de Carlos").await;
    let folder = ana
        .post("/drive/folders", json!({"name": "Recibos", "space_id": space}))
        .await
        .expect(200);
    let folder = folder["id"].as_str().unwrap();
    settle_devices(&everyone).await;
    // Anyone may put it in the trash.
    carlos
        .request("DELETE", &format!("/assets/{trashed}"), None)
        .await
        .expect(200);
    settle_devices(&everyone).await;
    let before = agreed_library(&devices, &space).await;
    assert_eq!(before.len(), 5, "{before:?}");
    let kept: BTreeSet<String> = before.iter().filter(|item| !item.contains(&own)).cloned().collect();
    assert_eq!(kept.len(), 4);

    let original = ana.query(&format!(
        "SELECT id FROM blob_refs WHERE asset_id = '{live}' AND kind = 'original' AND backend = 'telegram'"
    ));
    assert_eq!(original.len(), 1);
    let not_his = [
        (SyncEntity::Asset, live.as_str()),
        (SyncEntity::Asset, trashed.as_str()),
        (SyncEntity::Asset, betos.as_str()),
        (SyncEntity::Folder, folder),
        (SyncEntity::Blob, original[0].as_str()),
    ];
    let purge_all = |device_id: &str| -> Vec<SyncOperation> {
        let purge = |&(entity, id): &(SyncEntity, &str)| operation(device_id, entity, id, SyncOpKind::Purge, json!({}));
        not_his.iter().map(purge).collect()
    };

    // His own keys and account, without the check his client would make. The op on his own file shows that the batch
    // itself is good. Then the same as if a device of Ana had made it.
    let signer = carlos.signer(&space).await;
    let mut ops = purge_all(NO_DEVICE);
    ops.push(operation(
        NO_DEVICE,
        SyncEntity::Asset,
        &own,
        SyncOpKind::Purge,
        json!({}),
    ));
    let anas_device = ana.space_context(&space).await.device.device_id;
    for ops in [ops, purge_all(&anas_device)] {
        let mut refused = Vec::new();
        for device in everyone {
            refused.push(device.refused_ops(&space).await);
        }
        carlos.post_forged(&space, &signer, ops).await;
        settle_devices(&everyone).await;
        for ((name, device), refused) in devices.iter().zip(refused) {
            let expected = refused + not_his.len() as i64;
            assert_eq!(device.refused_ops(&space).await, expected, "{name}");
        }
        assert_eq!(agreed_library(&devices, &space).await, kept);
    }

    // It is all there still, for devices that never opened it too.
    for (name, device) in devices {
        assert_eq!(device.download(&live).await, b"de Ana", "{name}");
        assert_eq!(device.download(&betos).await, b"de Beto", "{name}");
    }
    let restored = ana.post("/trash/restore", json!({"ids": [trashed]})).await.expect(200);
    assert_eq!(restored["restored"], 1);
    settle_devices(&everyone).await;
    let library = agreed_library(&devices, &space).await;
    assert_eq!(library.len(), 4);
    assert!(!library.iter().any(|item| item.starts_with("trash ")), "{library:?}");
    for (name, device) in devices {
        assert_eq!(device.download(&trashed).await, b"de Ana, en la papelera", "{name}");
    }
}

#[tokio::test]
async fn s6_the_date_a_member_claims_does_not_empty_the_trash() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;
    let hers = share(&ana, &space, "familia.txt", b"foto de familia").await;
    settle_devices(&[&ana, &carlos]).await;

    let started = Utc::now();
    let signer = carlos.signer(&space).await;
    let long_ago = operation(
        NO_DEVICE,
        SyncEntity::Asset,
        &hers,
        SyncOpKind::Upsert,
        json!({"deleted_at": "2020-01-01T00:00:00.000000Z"}),
    );
    carlos.post_forged(&space, &signer, vec![long_ago]).await;
    settle_devices(&[&ana, &carlos]).await;

    for (name, device) in [("Ana", &ana), ("Carlos", &carlos)] {
        let trash = device.get(&format!("/trash?space={space}")).await.expect(200);
        let purge_at = trash["items"][0]["purge_at"].as_str().unwrap();
        let purge_at = purge_at.parse::<DateTime<Utc>>().unwrap();
        assert!(purge_at >= started + Duration::days(29), "{name}: {purge_at}");
    }
    let restored = ana.post("/trash/restore", json!({"ids": [hers]})).await.expect(200);
    assert_eq!(restored["restored"], 1);
    assert_eq!(ana.download(&hers).await, b"foto de familia");
}

// S11 ------------------------------------------------------------------------------------------------------------

/// Carlos asked to join the space Ana has with Beto. Beto wants to be taken for him.
struct Doorstep {
    ana: Person,
    tablet: Person,
    beto: Person,
    carlos: Person,
    space: String,
    invite: Value,
    join: Value,
    /// Keys Beto made.
    intruder: MemberKeys,
    _dir: TempDir,
}

async fn doorstep() -> Doorstep {
    let dir = tempfile::tempdir().unwrap();
    let (ana, ana_code) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (beto, _) = Person::with_vault(dir.path(), "beto", BETO).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &beto, &space, BETO).await;
    let tablet = another_device(dir.path(), "ana-tablet", ANA, &ana, &ana_code).await;
    settle_devices(&[&ana, &tablet, &beto]).await;
    let (invite, join) = ask(&ana, &carlos, &space).await;
    assert!(
        join["safety_emojis"]
            .as_array()
            .is_some_and(|emojis| !emojis.is_empty())
    );
    Doorstep {
        ana,
        tablet,
        beto,
        carlos,
        space,
        invite,
        join,
        intruder: SpaceCrypto::default().generate_member_keys(1),
        _dir: dir,
    }
}

impl Doorstep {
    fn link(&self) -> InviteLink {
        InviteLink::parse(&link_of(&self.invite)).unwrap()
    }

    /// The devices of the members, by name.
    fn members(&self) -> [(&'static str, &Person); 3] {
        [
            ("Ana's laptop", &self.ana),
            ("Ana's tablet", &self.tablet),
            ("Beto", &self.beto),
        ]
    }

    async fn post_hello(&self, bytes: &[u8]) {
        self.beto
            .post_to_channel(&self.space, SyncMessageKind::Invite, bytes)
            .await;
    }

    /// Ana lets Carlos in by his Telegram account, before any device of his introduced itself.
    async fn approve(&self, invite: &Value) {
        let path = format!(
            "/spaces/{}/invites/{}/approve",
            self.space,
            invite["id"].as_str().unwrap()
        );
        let body = json!({"user_id": CARLOS, "sign_pub": null, "emojis_match": false});
        self.ana.post(&path, body).await.expect(200);
    }

    async fn join_state(&self, join: &Value) -> Value {
        let path = format!("/spaces/joins/{}", join["id"].as_str().unwrap());
        self.carlos.get(&path).await.expect(200)["state"].clone()
    }

    /// The grants of `invite` in the channel.
    async fn grants(&self, invite: &Value) -> Vec<SpaceGrantDocument> {
        let mut grants = self.beto.grants(&self.space).await;
        grants.retain(|grant| invite["id"] == grant.invite_id.as_str());
        grants
    }

    fn intruder_opens(&self, grant: &SpaceGrantDocument) -> bool {
        let aad = invite_grant_aad(&grant.space_id, &grant.invite_id);
        SpaceCrypto::default()
            .open_for_member(&self.intruder, &grant.sealed, &aad)
            .is_ok()
    }

    async fn assert_only_the_family(&self) {
        for (name, device) in self.members() {
            assert_eq!(device.member_ids(&self.space).await, [ANA, BETO], "{name}");
        }
        assert!(self.carlos.listed(&self.space).await.is_none());
    }

    /// Carlos is in with the keys his device showed in `join`, and any two people see the same emojis.
    async fn assert_the_real_carlos_is_in(&self, join: &Value) {
        assert_eq!(self.join_state(join).await, "completed");
        let shown = &join["safety_emojis"];
        for (name, device) in self.members() {
            assert_eq!(device.member_ids(&self.space).await, [ANA, CARLOS, BETO], "{name}");
        }
        for device in [&self.ana, &self.tablet] {
            assert_eq!(&device.member(&self.space, CARLOS).await["safety_emojis"], shown);
        }
        assert_eq!(&self.carlos.member(&self.space, ANA).await["safety_emojis"], shown);
        assert_eq!(
            self.carlos.member(&self.space, BETO).await["safety_emojis"],
            self.beto.member(&self.space, CARLOS).await["safety_emojis"]
        );
    }
}

#[tokio::test]
async fn s11_substituted_keys_show_other_emojis_before_anyone_is_let_in() {
    let _serial = serial();
    let door = doorstep().await;
    door.post_hello(&hello_as(&door.link(), CARLOS, "Carlos Ruiz", &door.intruder))
        .await;
    settle_devices(&[&door.ana, &door.tablet]).await;
    let intruder_pub = SpaceCrypto::default().sign_public_key(&door.intruder).unwrap();
    for device in [&door.ana, &door.tablet] {
        let introduced = device.invite_now(&door.space, &door.invite["id"]).await["introduced"].clone();
        assert_eq!(introduced.as_array().map(Vec::len), Some(1), "{introduced}");
        assert_eq!(introduced[0]["user_id"], CARLOS);
        assert_eq!(introduced[0]["sign_pub"], b64url_encode(&intruder_pub));
        assert!(!introduced[0]["safety_emojis"].as_array().unwrap().is_empty());
        assert_ne!(introduced[0]["safety_emojis"], door.join["safety_emojis"]);
    }

    // They do not match, so Ana cancels: nobody got anything.
    let path = format!("/spaces/{}/invites/{}", door.space, door.invite["id"].as_str().unwrap());
    door.ana.request("DELETE", &path, None).await.expect(200);
    settle_devices(&[&door.ana, &door.tablet, &door.beto, &door.carlos]).await;
    assert_eq!(door.join_state(&door.join).await, "rejected");
    assert!(door.grants(&door.invite).await.is_empty());
    door.assert_only_the_family().await;

    // A new invitation, which Beto does not have.
    let (invite, join) = ask(&door.ana, &door.carlos, &door.space).await;
    door.approve(&invite).await;
    settle_devices(&[&door.ana, &door.tablet, &door.beto, &door.carlos]).await;
    door.assert_the_real_carlos_is_in(&join).await;
    let grants = door.grants(&invite).await;
    assert!(!grants.is_empty() && !grants.iter().any(|grant| door.intruder_opens(grant)));
}

#[tokio::test]
async fn s11_substituted_keys_that_got_in_show_other_emojis_and_go_with_the_member() {
    let _serial = serial();
    let door = doorstep().await;
    door.approve(&door.invite).await;
    // Beto is faster than Carlos's device.
    door.post_hello(&hello_as(&door.link(), CARLOS, "Carlos Ruiz", &door.intruder))
        .await;
    settle_devices(&[&door.ana, &door.tablet, &door.beto, &door.carlos]).await;
    let grants = door.grants(&door.invite).await;
    assert!(
        grants.iter().any(|grant| door.intruder_opens(grant)),
        "the attack worked so far"
    );

    // The keys everyone knows as Carlos's are not the ones on his screen, and he never got in.
    for device in [&door.ana, &door.tablet] {
        let known = device.member(&door.space, CARLOS).await;
        assert!(!known["safety_emojis"].as_array().unwrap().is_empty());
        assert_ne!(known["safety_emojis"], door.join["safety_emojis"]);
        assert_eq!(known["verified"], false);
    }
    assert_ne!(door.join_state(&door.join).await, "completed");
    assert!(door.carlos.listed(&door.space).await.is_none());

    // Ana compares them with him and removes that member. His keys sign for nobody from then on.
    door.ana
        .request("DELETE", &format!("/spaces/{}/members/{CARLOS}", door.space), None)
        .await
        .expect(200);
    settle_devices(&[&door.ana, &door.tablet, &door.beto]).await;
    door.assert_only_the_family().await;
    let forger = Signer {
        user_id: CARLOS,
        keyring: door.beto.signer(&door.space).await.keyring,
        keys: door.intruder.clone(),
    };
    let forged = operation(
        NO_DEVICE,
        SyncEntity::Asset,
        "asset_forged",
        SyncOpKind::Upsert,
        asset_fields("falsa.txt"),
    );
    let message = door.beto.post_forged(&door.space, &forger, vec![forged]).await;
    for (name, device) in door.members() {
        device.pass().await;
        assert_eq!(
            device.last_skipped(&door.space).await,
            Some((message, "member_removed".to_string())),
            "{name}"
        );
        assert!(device.library(&door.space).await.is_empty(), "{name}");
    }
    door.carlos.pass().await;
    assert_ne!(door.join_state(&door.join).await, "completed");
    door.assert_only_the_family().await;
}

#[tokio::test]
async fn s11_a_hello_without_the_link_secret_gets_no_grant() {
    let _serial = serial();
    let door = doorstep().await;
    // Beto knows everything of the invitation but its secret.
    let guess = InviteLink {
        secret: vec![7; 32],
        ..door.link()
    };
    door.post_hello(&hello_as(&guess, CARLOS, "Carlos Ruiz", &door.intruder))
        .await;
    settle_devices(&[&door.ana, &door.tablet]).await;
    for device in [&door.ana, &door.tablet] {
        let invite = device.invite_now(&door.space, &door.invite["id"]).await;
        assert_eq!(invite["requests"].as_array().map(Vec::len), Some(1), "Carlos asked");
        assert_eq!(invite["introduced"], json!([]), "nobody introduced themselves");
    }
    door.approve(&door.invite).await;
    settle_devices(&[&door.ana, &door.tablet, &door.beto]).await;
    door.assert_only_the_family().await;
    assert!(door.grants(&door.invite).await.is_empty());

    // Carlos's device introduces itself, and Beto repeats its hello with his own keys in it.
    door.carlos.pass().await;
    let intruder_pub = SpaceCrypto::default().sign_public_key(&door.intruder).unwrap();
    let hellos = door.beto.hellos(&door.space).await;
    let real = hellos
        .iter()
        .find(|hello| hello.user_id == CARLOS && hello.sign_pub != intruder_pub)
        .expect("Carlos's hello");
    door.post_hello(&hello_with_other_keys(real, &door.intruder)).await;
    settle_devices(&[&door.ana, &door.tablet, &door.beto, &door.carlos]).await;
    door.assert_the_real_carlos_is_in(&door.join).await;
    let grants = door.grants(&door.invite).await;
    assert!(!grants.is_empty() && !grants.iter().any(|grant| door.intruder_opens(grant)));
}
