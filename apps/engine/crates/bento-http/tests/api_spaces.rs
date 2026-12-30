//! `/api/spaces`: shared spaces, members, invitations and joins (`docs/api/shared-spaces-contract.md` §§ 1, 4-6, 12).

mod common;

use serde_json::{Value, json};

use bento_domain::space_invites::InviteLink;
use bento_domain::sync_codec::b64url_encode;
use bento_infrastructure::settings::Settings;
use common::people::{ANA, CARLOS, Person, SITE, admit, ask, link_of, settle, upload};
use common::{App, exec_sql, fresh_runtime, items, keys, serial};

// Flag off -------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn with_the_flag_off_only_the_personal_space_exists() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = common::vault_app(dir.path()).await;
    fresh_runtime();
    let app = App::new(Settings {
        spaces_enabled: false,
        ..app.settings.clone()
    });

    let listing = app.get("/api/spaces").await.expect(200);
    assert_eq!((&listing["limit"], &listing["can_create"]), (&json!(4), &json!(false)));
    assert_eq!(listing["enabled"], false);
    let spaces = items(&listing);
    assert_eq!(spaces.len(), 1);
    let personal = &spaces[0];
    assert_eq!(
        (
            &personal["id"],
            &personal["kind"],
            &personal["role"],
            &personal["state"]
        ),
        (
            &json!("personal"),
            &json!("personal"),
            &json!("owner"),
            &json!("active")
        )
    );
    assert!(personal["name"].is_null() && personal["color"].is_null() && personal["owner"].is_null());

    let link = json!({"link": "bento://invite?v=1&d=abc"});
    for (method, path, body) in [
        ("POST", "/spaces", Some(json!({"name": "Familia", "color": "green"}))),
        ("GET", "/spaces/personal", None),
        ("PATCH", "/spaces/spc_a", Some(json!({"notify": false}))),
        ("DELETE", "/spaces/spc_a", Some(json!({"confirm_name": "Familia"}))),
        ("POST", "/spaces/spc_a/leave", None),
        ("POST", "/spaces/spc_a/dismiss", None),
        ("POST", "/spaces/spc_a/repair", None),
        ("GET", "/spaces/spc_a/members", None),
        ("DELETE", "/spaces/spc_a/members/7", None),
        ("GET", "/spaces/spc_a/members/7/avatar", None),
        (
            "POST",
            "/spaces/spc_a/members/7/verify",
            Some(json!({"verified": true})),
        ),
        ("GET", "/spaces/spc_a/invites", None),
        ("POST", "/spaces/spc_a/invites", None),
        ("GET", "/spaces/spc_a/invites/inv_a", None),
        ("DELETE", "/spaces/spc_a/invites/inv_a", None),
        (
            "POST",
            "/spaces/spc_a/invites/inv_a/approve",
            Some(json!({"user_id": 7})),
        ),
        (
            "POST",
            "/spaces/spc_a/invites/inv_a/reject",
            Some(json!({"user_id": 7})),
        ),
        ("POST", "/spaces/joins/preview", Some(link.clone())),
        ("POST", "/spaces/joins", Some(link)),
        ("GET", "/spaces/joins", None),
        ("GET", "/spaces/joins/join_a", None),
        ("DELETE", "/spaces/joins/join_a", None),
        ("GET", "/spaces/spc_a/events", None),
        (
            "POST",
            "/spaces/spc_a/events/ack",
            Some(json!({"mark": "seen", "items": []})),
        ),
        (
            "POST",
            "/spaces/transfer",
            Some(json!({"asset_ids": ["asset_a"], "target_space_id": "spc_a", "mode": "copy"})),
        ),
        ("GET", "/spaces/transfers", None),
        ("GET", "/spaces/transfers/xfer_a", None),
        ("DELETE", "/spaces/transfers/xfer_a", None),
        ("POST", "/spaces/transfers/xfer_a/undo", None),
    ] {
        let answer = app.request(method, &format!("/api{path}"), body).await;
        assert_eq!(
            answer.error_code(),
            "spaces_disabled",
            "{method} {path}: {}",
            answer.text()
        );
        assert_eq!(answer.code(), 404, "{method} {path}");
    }
    // Whatever else is wrong with the request.
    let wrong = json!({"name": 1, "color": [], "notify": "x", "verified": "x", "user_id": "x", "link": 1});
    for (method, path) in [
        ("POST", "/spaces"),
        ("PATCH", "/spaces/spc_a"),
        ("DELETE", "/spaces/spc_a"),
        ("POST", "/spaces/spc_a/leave"),
        ("GET", "/spaces/spc_a/members?include_former=x"),
        ("GET", "/spaces/spc_a/invites?include_finished=x"),
        ("POST", "/spaces/spc_a/members/7/verify"),
        ("POST", "/spaces/spc_a/invites/inv_a/approve"),
        ("POST", "/spaces/spc_a/invites/inv_a/reject"),
        ("POST", "/spaces/joins/preview"),
        ("POST", "/spaces/joins"),
        ("GET", "/spaces/spc_a/events?limit=x"),
        ("POST", "/spaces/spc_a/events/ack"),
        ("POST", "/spaces/transfer"),
    ] {
        for body in [Some(wrong.clone()), Some(json!([])), None] {
            app.request(method, &format!("/api{path}"), body)
                .await
                .expect_error(404, "spaces_disabled");
        }
    }

    let shared = format!("spc_{}", "a".repeat(22));
    upload(&app, &shared, "nota.txt", b"hola")
        .await
        .expect_error(404, "space_not_found");
    let status = app.get("/api/sync/status").await.expect(200);
    assert_eq!(status["spaces"].as_array().map(Vec::len), Some(1));
}

// Spaces ---------------------------------------------------------------------------------------------------------

/// A vault is ready a moment before this device's sync is attached to it.
#[tokio::test]
async fn nothing_is_created_or_joined_until_the_personal_sync_is_attached() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let space = ana.create_space("Familia").await;
    let link = json!({"link": link_of(&ana.invite(&space).await)});
    let carlos = Person::sign_in(dir.path(), "carlos", CARLOS).await;
    let created = carlos.request("POST", "/vault", None).await.expect(200);
    assert_eq!(created["vault"]["state"], "ready");

    let chats = || std::fs::read_dir(dir.path().join("cloud/chats")).unwrap().count();
    let before = chats();
    let new = json!({"name": "Amigos", "color": "green"});
    let listing = carlos.get("/spaces").await.expect(200);
    assert_eq!(
        (&listing["can_create"], &listing["enabled"]),
        (&json!(false), &json!(true)),
        "on, and not ready yet"
    );
    let preview = carlos.post("/spaces/joins/preview", link.clone()).await.expect(200);
    assert_eq!(
        (&preview["can_join"], &preview["reason"]),
        (&json!(false), &json!("vault_not_ready"))
    );
    for (path, body) in [("/spaces", &new), ("/spaces/joins", &link)] {
        carlos
            .post(path, body.clone())
            .await
            .expect_error(409, "vault_not_ready");
    }
    assert_eq!(chats(), before, "nothing was created in Telegram");
    assert_eq!(items(&carlos.get("/spaces").await.expect(200)).len(), 1);
    assert!(items(&carlos.get("/spaces/joins").await.expect(200)).is_empty());

    carlos.attach().await;
    assert_eq!(carlos.get("/spaces").await.expect(200)["can_create"], true);
    let preview = carlos.post("/spaces/joins/preview", link.clone()).await.expect(200);
    assert_eq!((&preview["can_join"], &preview["reason"]), (&json!(true), &Value::Null));
    let join = carlos.post("/spaces/joins", link).await.expect(200);
    assert_eq!(join["state"], "waiting_approval");
    carlos.post("/spaces", new).await.expect(200);
    assert_eq!(items(&carlos.get("/spaces").await.expect(200)).len(), 2);
}

#[tokio::test]
async fn spaces_are_created_changed_and_deleted_by_their_owner() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let stranger = Person::new(dir.path(), "stranger");
    let new = json!({"name": "Familia", "color": "green"});
    stranger
        .post("/spaces", new.clone())
        .await
        .expect_error(409, "vault_not_ready");

    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    for wrong in [
        json!({"name": "  ", "color": "green"}),
        json!({"name": "Familia", "color": "pink"}),
    ] {
        ana.post("/spaces", wrong).await.expect_error(400, "validation_failed");
    }
    ana.post("/spaces", json!({"name": "Familia"})).await.expect(422);

    for wrong in [json!(""), json!("a b"), json!("a".repeat(65))] {
        let body = json!({"name": "Familia", "color": "green", "creation_id": wrong});
        let refused = ana.post("/spaces", body).await;
        refused.expect_error(400, "validation_failed");
    }
    ana.post(
        "/spaces",
        json!({"name": "Familia", "color": "green", "creation_id": 7}),
    )
    .await
    .expect(422);

    let new = json!({"name": "Familia", "color": "green", "creation_id": "web-1"});
    let created = ana.post("/spaces", new.clone()).await;
    assert_eq!(created.header("cache-control").as_deref(), Some("no-store"));
    let created = created.expect(200);
    assert_eq!(
        keys(&created),
        [
            "bootstrap",
            "color",
            "created_at",
            "deleting",
            "ended_at",
            "error",
            "id",
            "joined_at",
            "kind",
            "leaving",
            "members_count",
            "name",
            "notify",
            "owner",
            "pending_removals",
            "pending_requests",
            "repairing",
            "role",
            "state",
            "usage",
        ]
    );
    let id = created["id"].as_str().unwrap().to_string();
    let path = format!("/spaces/{id}");
    settle(&[&ana]).await;
    // The answer was lost: the client asks again, and there is still one space.
    assert_eq!(ana.post("/spaces", new).await.expect(200)["id"], id.as_str());
    let space = ana.get(&path).await.expect(200);
    assert_eq!(space["owner"], json!({"user_id": ANA, "name": "Ana Demo"}));
    assert_eq!(
        (
            &space["name"],
            &space["color"],
            &space["members_count"],
            &space["notify"]
        ),
        (&json!("Familia"), &json!("green"), &json!(1), &json!(true))
    );
    assert_eq!(space["usage"], json!({"files": 0, "bytes": 0}));
    assert_eq!(items(&ana.get("/spaces").await.expect(200)).len(), 2);
    let status = ana.get("/sync/status").await.expect(200);
    let synced: Vec<&Value> = status["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|space| &space["space_id"])
        .collect();
    assert_eq!(synced, [&json!("personal"), &json!(id)]);

    let renamed = ana
        .patch(&path, json!({"name": "La familia", "color": "shu", "notify": false}))
        .await
        .expect(200);
    assert_eq!(
        (&renamed["name"], &renamed["color"], &renamed["notify"]),
        (&json!("La familia"), &json!("shu"), &json!(false))
    );
    ana.cycle().await;
    ana.request("POST", &format!("{path}/repair"), None).await.expect(200);
    settle(&[&ana]).await;
    assert_eq!(ana.get(&path).await.expect(200)["repairing"], false);

    for missing in [
        "/spaces/spc_none",
        "/spaces/spc_none/members",
        "/spaces/spc_none/invites",
    ] {
        ana.get(missing).await.expect_error(404, "space_not_found");
    }
    ana.patch("/spaces/personal", json!({"name": "Mío"}))
        .await
        .expect_error(404, "space_not_found");
    ana.request("POST", &format!("{path}/leave"), None)
        .await
        .expect_error(409, "space_owner_cannot_leave");
    ana.request("POST", &format!("{path}/dismiss"), None)
        .await
        .expect_error(400, "validation_failed");
    ana.request("DELETE", &format!("{path}/members/{ANA}"), None)
        .await
        .expect_error(409, "space_owner_cannot_be_removed");
    for member in ["12", "someone"] {
        ana.request("DELETE", &format!("{path}/members/{member}"), None)
            .await
            .expect_error(404, "space_member_not_found");
    }

    for name in ["Dos", "Tres", "Cuatro"] {
        ana.create_space(name).await;
    }
    assert_eq!(ana.get("/spaces").await.expect(200)["can_create"], false);
    ana.post("/spaces", json!({"name": "Cinco", "color": "amber"}))
        .await
        .expect_error(409, "space_limit_reached");

    let wrong = ana
        .request("DELETE", &path, Some(json!({"confirm_name": "Familia"})))
        .await;
    wrong.expect_error(400, "space_confirm_mismatch");
    let deleted = ana
        .request("DELETE", &path, Some(json!({"confirm_name": " La familia "})))
        .await;
    assert_eq!(deleted.expect(200), json!({"deleted": true}));
    settle(&[&ana]).await;
    let ended = ana.get(&path).await.expect(200);
    assert_eq!(ended["state"], "closed");
    assert!(ended["ended_at"].is_string());
    let dismissed = ana.request("POST", &format!("{path}/dismiss"), None).await.expect(200);
    assert_eq!(dismissed, json!({"dismissed": true}));
    ana.get(&path).await.expect_error(404, "space_not_found");
}

// Members --------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn members_see_and_verify_each_other_and_only_the_owner_decides() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    let link = admit(&ana, &carlos, &space, CARLOS).await;
    let path = format!("/spaces/{space}");

    let mine = carlos.member(&space, CARLOS).await;
    assert!(mine["me"] == true && mine["safety_emojis"].is_null() && mine["role"] == "member");
    let members = items(&carlos.get(&format!("{path}/members")).await.expect(200));
    assert_eq!(
        members.iter().map(|member| &member["user_id"]).collect::<Vec<_>>(),
        [&json!(ANA), &json!(CARLOS)]
    );
    let shown = ana.member(&space, CARLOS).await;
    assert_eq!(
        (&shown["verified"], &shown["key_changed"]),
        (&json!(false), &json!(false))
    );
    assert!(!shown["safety_emojis"].as_array().unwrap().is_empty());
    assert_eq!(
        shown["safety_emojis"],
        carlos.member(&space, ANA).await["safety_emojis"]
    );

    let verify = format!("{path}/members/{CARLOS}/verify");
    ana.post(&verify, json!({"verified": true, "safety_emojis": ["🐙"]}))
        .await
        .expect_error(409, "space_request_changed");
    let marked = ana
        .post(
            &verify,
            json!({"verified": true, "safety_emojis": shown["safety_emojis"]}),
        )
        .await
        .expect(200);
    assert_eq!(marked["verified"], true);
    // A mark for another key says that the key changed, not that this one was compared.
    exec_sql(
        &ana.app.data_dir(),
        &format!("UPDATE space_members SET verified_fingerprint = 'other' WHERE user_id = {CARLOS}"),
    );
    let changed = ana.member(&space, CARLOS).await;
    assert_eq!(
        (&changed["verified"], &changed["key_changed"]),
        (&json!(false), &json!(true))
    );
    let notices = ana.attention("space_key_changed").await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    let cleared = ana.post(&verify, json!({"verified": false})).await.expect(200);
    assert_eq!(
        (&cleared["verified"], &cleared["key_changed"]),
        (&json!(false), &json!(false))
    );
    assert!(ana.attention("space_key_changed").await.is_empty());
    ana.post(&format!("{path}/members/{ANA}/verify"), json!({"verified": true}))
        .await
        .expect_error(400, "validation_failed");
    ana.post(&format!("{path}/members/12/verify"), json!({"verified": true}))
        .await
        .expect_error(404, "space_member_not_found");

    let photo = carlos.get(&format!("{path}/members/{ANA}/avatar")).await;
    match photo.code() {
        200 => assert_eq!(photo.header("content-type").as_deref(), Some("image/jpeg")),
        _ => {
            photo.expect_error(404, "avatar_not_found");
        }
    }
    carlos
        .get(&format!("{path}/members/12/avatar"))
        .await
        .expect_error(404, "space_member_not_found");

    for (method, route, body) in [
        ("PATCH", path.clone(), Some(json!({"name": "Mía"}))),
        ("DELETE", path.clone(), Some(json!({"confirm_name": "Familia"}))),
        ("POST", format!("{path}/repair"), None),
        ("GET", format!("{path}/invites"), None),
        ("POST", format!("{path}/invites"), None),
        ("DELETE", format!("{path}/members/{ANA}"), None),
    ] {
        let refused = carlos.request(method, &route, body).await;
        assert_eq!(refused.error_code(), "space_owner_required", "{method} {route}");
        assert_eq!(refused.code(), 403, "{method} {route}");
    }
    let quiet = carlos.patch(&path, json!({"notify": false})).await.expect(200);
    assert_eq!(quiet["notify"], false);
    let again = carlos
        .post("/spaces/joins/preview", json!({"link": link}))
        .await
        .expect(200);
    assert_eq!(
        (&again["already_member"], &again["can_join"]),
        (&json!(true), &json!(false))
    );
    carlos
        .post("/spaces/joins", json!({"link": link}))
        .await
        .expect_error(409, "space_already_member");

    // A removal is not done until the keys changed too (S35-R7).
    let removal = ana
        .request("DELETE", &format!("{path}/members/{CARLOS}"), None)
        .await
        .expect(200);
    assert_eq!(removal["telegram_removed"], true);
    assert_eq!(removal["member"]["user_id"], CARLOS);
    assert_eq!(ana.get(&path).await.expect(200)["pending_removals"], json!([CARLOS]));
    settle(&[&ana]).await;
    assert_eq!(ana.get(&path).await.expect(200)["pending_removals"], json!([]));
    assert!(ana.member(&space, CARLOS).await["removed_at"].is_string());
    let left = items(&ana.get(&format!("{path}/members")).await.expect(200));
    assert_eq!(left.len(), 1);
    ana.assert_no_secrets(&space, &[&link]).await;
    carlos.assert_no_secrets(&space, &[&link]).await;
}

#[tokio::test]
async fn only_the_owner_or_whoever_added_it_deletes_an_item_forever() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;

    let mut ids = Vec::new();
    for name in ["de-ana.txt", "de-carlos.txt"] {
        let asset = upload(&carlos.app, &space, name, name.as_bytes()).await.expect(200);
        assert_eq!(asset["space_id"], space.as_str());
        ids.push(asset["id"].as_str().unwrap().to_string());
    }
    // What the space's sync records of what others add.
    for (asset_id, user_id) in ids.iter().zip([ANA, CARLOS]) {
        exec_sql(
            &carlos.app.data_dir(),
            &format!("UPDATE assets SET added_by_user_id = {user_id} WHERE id = '{asset_id}'"),
        );
        carlos
            .request("DELETE", &format!("/assets/{asset_id}"), None)
            .await
            .expect(200);
    }
    carlos
        .post("/trash/purge", json!({"ids": [ids[0]]}))
        .await
        .expect_error(403, "space_purge_not_allowed");
    let bulk = carlos.post("/trash/purge", json!({"ids": ids})).await.expect(200);
    assert_eq!((&bulk["purged"], &bulk["kept"]), (&json!(1), &json!(1)), "{bulk}");
    let trash = items(&carlos.get(&format!("/trash?space={space}")).await.expect(200));
    assert_eq!(
        trash.iter().map(|item| &item["id"]).collect::<Vec<_>>(),
        [&json!(ids[0])]
    );
    assert!(items(&carlos.get("/trash").await.expect(200)).is_empty());
}

#[tokio::test]
async fn members_like_and_comment_and_only_touch_what_they_may() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &carlos, &space, CARLOS).await;
    let asset = upload(&carlos.app, &space, "playa.txt", b"playa").await.expect(200);
    let asset_id = asset["id"].as_str().unwrap();
    let social = format!("/spaces/{space}/assets/{asset_id}/social");

    let empty = carlos.get(&social).await.expect(200);
    assert_eq!(
        empty["likes"],
        json!({"count": 0, "liked_by_me": false, "user_ids": []})
    );
    assert_eq!(empty["comments"], json!([]));

    let liked = carlos
        .request(
            "PUT",
            &format!("/spaces/{space}/assets/{asset_id}/like"),
            Some(json!({"liked": true})),
        )
        .await
        .expect(200);
    assert_eq!(
        liked["likes"],
        json!({"count": 1, "liked_by_me": true, "user_ids": [CARLOS]})
    );
    let commented = carlos
        .post(
            &format!("/spaces/{space}/assets/{asset_id}/comments"),
            json!({"text": "Qué día"}),
        )
        .await
        .expect(200);
    let comment = &commented["comments"][0];
    assert_eq!(
        (&comment["text"], &comment["pending"]),
        (&json!("Qué día"), &json!(true))
    );
    assert_eq!(
        (&comment["can_edit"], &comment["can_delete"]),
        (&json!(true), &json!(true))
    );
    let comment_id = comment["id"].as_str().unwrap().to_string();
    carlos
        .post(
            &format!("/spaces/{space}/assets/{asset_id}/comments"),
            json!({"text": "  "}),
        )
        .await
        .expect_error(400, "validation_failed");

    let path = format!("/spaces/{space}/comments/{comment_id}");
    let edited = carlos
        .patch(&path, json!({"text": "Qué día tan bonito"}))
        .await
        .expect(200);
    let comment = &edited["comments"][0];
    assert_eq!(
        (&comment["text"], &comment["edited"]),
        (&json!("Qué día tan bonito"), &json!(true))
    );

    // What the space's sync records of a comment the organizer wrote.
    exec_sql(
        &carlos.app.data_dir(),
        &format!(
            "INSERT INTO space_comments (space_id, id, asset_id, author_user_id, text, created_hlc, text_hlc, \
             edited, message_id) VALUES ('{space}', 'c_ana', '{asset_id}', {ANA}, 'Hola', '1', '1', 0, 9)"
        ),
    );
    let both = carlos.get(&social).await.expect(200);
    let theirs = both["comments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "c_ana")
        .unwrap();
    assert_eq!(
        (&theirs["can_edit"], &theirs["can_delete"]),
        (&json!(false), &json!(false)),
        "{both}"
    );
    let others = format!("/spaces/{space}/comments/c_ana");
    carlos
        .patch(&others, json!({"text": "Otro"}))
        .await
        .expect_error(403, "space_comment_not_allowed");
    carlos
        .request("DELETE", &others, None)
        .await
        .expect_error(403, "space_comment_not_allowed");

    let deleted = carlos.request("DELETE", &path, None).await.expect(200);
    let mine = deleted["comments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == comment_id.as_str())
        .unwrap();
    assert_eq!((&mine["deleted"], &mine["text"]), (&json!(true), &Value::Null));
    assert_eq!(mine["deleted_by_user_id"], json!(CARLOS));
    let unliked = carlos
        .request(
            "PUT",
            &format!("/spaces/{space}/assets/{asset_id}/like"),
            Some(json!({"liked": false})),
        )
        .await
        .expect(200);
    assert_eq!(unliked["likes"]["count"], json!(0));
    // Past the daily limit the others would drop it, so it is refused here.
    let today = chrono::Utc::now().format("%Y-%m-%d");
    exec_sql(
        &carlos.app.data_dir(),
        &format!(
            "UPDATE space_sync_state SET value = '{{\"day\": \"{today}\", \"comments\": 300, \"likes\": 2}}' \
             WHERE space_id = '{space}' AND key = 'space.social_sent'"
        ),
    );
    carlos
        .post(
            &format!("/spaces/{space}/assets/{asset_id}/comments"),
            json!({"text": "Uno más"}),
        )
        .await
        .expect_error(429, "space_social_limit");
    carlos
        .request("DELETE", &format!("/spaces/{space}/comments/nope"), None)
        .await
        .expect_error(404, "space_comment_not_found");
}

// Invitations ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_approval_is_bound_to_the_keys_that_were_shown() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;

    let invite = ana.invite(&space).await;
    assert_eq!((&invite["state"], &invite["space_id"]), (&json!("open"), &json!(space)));
    let link = link_of(&invite);
    assert!(link.starts_with("bento://invite?"));
    assert!(
        invite["web_link"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{SITE}/invite#"))
    );
    assert!(!invite["qr"]["rows"].as_array().unwrap().is_empty());
    assert_eq!((&invite["requests"], &invite["approved"]), (&json!([]), &Value::Null));

    let preview = carlos
        .post("/spaces/joins/preview", json!({"link": invite["web_link"]}))
        .await;
    assert_eq!(preview.header("cache-control").as_deref(), Some("no-store"));
    let preview = preview.expect(200);
    assert_eq!(preview["space"], json!({"name": "Familia", "color": "green"}));
    assert_eq!(preview["owner"], json!({"name": "Ana Demo"}));
    assert_eq!(preview["space_id"], space.as_str());
    assert_eq!((&preview["can_join"], &preview["reason"]), (&json!(true), &Value::Null));
    let own = ana
        .post("/spaces/joins/preview", json!({"link": link}))
        .await
        .expect(200);
    assert_eq!((&own["can_join"], &own["reason"]), (&json!(false), &json!("own_space")));

    let join = carlos.post("/spaces/joins", json!({"link": link})).await;
    assert_eq!(join.header("cache-control").as_deref(), Some("no-store"));
    let join = join.expect(200);
    assert_eq!(
        (&join["state"], &join["space_id"]),
        (&json!("waiting_approval"), &json!(space))
    );
    assert!(!join["safety_emojis"].as_array().unwrap().is_empty());
    assert_eq!(join["readmission"], false);
    assert!(join["error"].is_null());
    let join_path = format!("/spaces/joins/{}", join["id"].as_str().unwrap());
    assert_eq!(carlos.get(&join_path).await.expect(200), join);
    assert_eq!(items(&carlos.get("/spaces/joins").await.expect(200)), [join.clone()]);

    ana.cycle().await;
    let asked = ana.invite_now(&space, &invite["id"]).await;
    let request = &asked["requests"][0];
    assert_eq!(
        (&request["user_id"], &request["name"], &request["state"]),
        (&json!(CARLOS), &json!("Carlos Ruiz"), &json!("pending"))
    );
    assert!(request["is_contact"].is_boolean());
    assert_eq!(asked["introduced"], json!([]), "not in the channels yet");
    let notices = ana.attention("space_join_request").await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["params"]["name"], "Carlos Ruiz");

    let invite_path = format!("/spaces/{space}/invites/{}", invite["id"].as_str().unwrap());
    let approve = format!("{invite_path}/approve");
    let other_key = b64url_encode(&[7; 32]);
    ana.post(
        &approve,
        json!({"user_id": CARLOS, "sign_pub": other_key, "emojis_match": true}),
    )
    .await
    .expect_error(409, "space_request_changed");
    ana.post(&approve, json!({"user_id": CARLOS, "sign_pub": "not base64!"}))
        .await
        .expect_error(400, "validation_failed");
    ana.post(&approve, json!({"user_id": 12, "sign_pub": null}))
        .await
        .expect_error(404, "space_request_not_found");
    ana.post(
        &format!("/spaces/{space}/invites/inv_none/approve"),
        json!({"user_id": CARLOS}),
    )
    .await
    .expect_error(404, "space_request_not_found");
    let approved = ana
        .post(
            &approve,
            json!({"user_id": CARLOS, "sign_pub": null, "emojis_match": false}),
        )
        .await
        .expect(200);
    assert_eq!(approved["approved"], json!({"user_id": CARLOS, "name": "Carlos Ruiz"}));
    assert_eq!((&approved["link"], &approved["qr"]), (&Value::Null, &Value::Null));
    assert!(approved["outcome"].is_null(), "not over yet");
    settle(&[&ana, &carlos]).await;

    let ended = ana.get(&invite_path).await.expect(200);
    assert_eq!((&ended["state"], &ended["link"]), (&json!("completed"), &Value::Null));
    let outcome = &ended["outcome"];
    assert_eq!(keys(outcome), ["finished_at", "readmission", "result", "user_id"]);
    assert_eq!(
        (&outcome["result"], &outcome["user_id"]),
        (&json!("granted"), &json!(CARLOS))
    );
    assert!(outcome["readmission"] == false && outcome["finished_at"].is_string());
    let invites = format!("/spaces/{space}/invites");
    assert!(items(&ana.get(&invites).await.expect(200)).is_empty(), "as before");
    let all = ana.get(&format!("{invites}?include_finished=true")).await.expect(200);
    assert_eq!(items(&all), [ended]);
    ana.get(&format!("{invites}?include_finished=x")).await.expect(422);
    ana.get(&format!("{invites}/inv_none"))
        .await
        .expect_error(404, "space_request_not_found");
    carlos.get(&invite_path).await.expect_error(403, "space_owner_required");

    assert_eq!(carlos.get(&join_path).await.expect(200)["state"], "completed");
    let joined = carlos.attention("space_joined").await;
    assert_eq!(joined.len(), 1, "{joined:?}");
    assert!(carlos.member(&space, CARLOS).await["me"] == true);
    let verified = ana.member(&space, CARLOS).await;
    assert_eq!(verified["verified"], false, "an approval is not a comparison");
    ana.request("DELETE", &invite_path, None)
        .await
        .expect_error(409, "space_invite_used");
    ana.assert_no_secrets(&space, &[&link]).await;
    carlos.assert_no_secrets(&space, &[&link]).await;
}

#[tokio::test]
async fn invitations_are_rejected_revoked_and_given_up() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (carlos, _) = Person::with_vault(dir.path(), "carlos", CARLOS).await;
    let space = ana.create_space("Familia").await;

    let (invite, join) = ask(&ana, &carlos, &space).await;
    let invite_path = format!("/spaces/{space}/invites/{}", invite["id"].as_str().unwrap());
    let person = json!({"user_id": CARLOS});
    ana.post(&format!("{invite_path}/reject"), json!({"user_id": 12}))
        .await
        .expect_error(404, "space_request_not_found");
    let rejected = ana
        .post(&format!("{invite_path}/reject"), person.clone())
        .await
        .expect(200);
    assert_eq!(rejected["requests"][0]["state"], "dismissed");
    ana.post(&format!("{invite_path}/approve"), person)
        .await
        .expect_error(404, "space_request_not_found");

    let join_path = format!("/spaces/joins/{}", join["id"].as_str().unwrap());
    let cancelled = carlos.request("DELETE", &join_path, None).await.expect(200);
    assert_eq!(cancelled["state"], "cancelled");
    for method in ["GET", "DELETE"] {
        carlos
            .request(method, "/spaces/joins/join_none", None)
            .await
            .expect_error(404, "space_not_found");
    }

    let second = ana.invite(&space).await;
    let second_path = format!("/spaces/{space}/invites/{}", second["id"].as_str().unwrap());
    let revoked = ana.request("DELETE", &second_path, None).await.expect(200);
    assert_eq!((&revoked["state"], &revoked["link"]), (&json!("revoked"), &Value::Null));
    assert_eq!(revoked["outcome"]["result"], "cancelled");
    carlos
        .post("/spaces/joins", json!({"link": link_of(&second)}))
        .await
        .expect_error(410, "space_invite_revoked");
    ana.post(&format!("{second_path}/approve"), json!({"user_id": CARLOS}))
        .await
        .expect_error(410, "space_invite_revoked");

    let mut old = InviteLink::parse(&link_of(&invite)).unwrap();
    old.expires_at -= chrono::Duration::days(30);
    let old = old.deep_link();
    let preview = carlos
        .post("/spaces/joins/preview", json!({"link": old}))
        .await
        .expect(200);
    assert_eq!(
        (&preview["can_join"], &preview["reason"]),
        (&json!(false), &json!("expired"))
    );
    carlos
        .post("/spaces/joins", json!({"link": old}))
        .await
        .expect_error(410, "space_invite_expired");

    let broken = "bento://invite?v=1&d=c2VjcmV0by1xdWUtbm8tc2UtcmVwaXRl";
    for route in ["/spaces/joins/preview", "/spaces/joins"] {
        carlos
            .post(route, json!({"link": broken}))
            .await
            .expect_error(400, "space_invite_invalid");
        for body in [
            json!(broken),
            json!([broken]),
            json!({"link": [broken]}),
            json!({"url": broken}),
        ] {
            carlos.post(route, body).await.expect(422);
        }
    }
    for (path, body) in carlos.answers.lock().unwrap().iter() {
        assert!(
            !body.contains("c2VjcmV0by1xdWUtbm8tc2UtcmVwaXRl"),
            "{path} repeats the link"
        );
    }
    carlos
        .assert_no_secrets(&space, &[&link_of(&invite), &link_of(&second), &old])
        .await;
}

#[tokio::test]
async fn a_readmission_needs_the_emojis_compared_and_verifies_nobody() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (ana, _) = Person::with_vault(dir.path(), "ana", ANA).await;
    let (lost, recovery_code) = Person::with_vault(dir.path(), "carlos-lost", CARLOS).await;
    let space = ana.create_space("Familia").await;
    admit(&ana, &lost, &space, CARLOS).await;
    drop(lost);

    // The lost device sent nothing of Carlos's personal space, so his recovery kit brings back his vault but not
    // this space.
    let carlos = Person::sign_in(dir.path(), "carlos", CARLOS).await;
    carlos
        .post("/vault/unlock", json!({"recovery_code": recovery_code}))
        .await
        .expect(200);
    carlos.attach().await;
    let (invite, join) = ask(&ana, &carlos, &space).await;
    settle(&[&carlos, &ana]).await;
    let asked = ana.invite_now(&space, &invite["id"]).await;
    let shown = asked["readmissions"][0].clone();
    assert_eq!(shown["user_id"], CARLOS, "{:?}", asked["readmissions"]);
    assert_eq!(asked["requests"][0]["is_contact"], Value::Null, "not known");
    let join_path = format!("/spaces/joins/{}", join["id"].as_str().unwrap());
    let waiting = carlos.get(&join_path).await.expect(200);
    assert_eq!(shown["safety_emojis"], waiting["safety_emojis"]);
    assert_eq!(
        (&waiting["state"], &waiting["readmission"]),
        (&json!("joining"), &json!(true))
    );

    let approve = format!("/spaces/{space}/invites/{}/approve", invite["id"].as_str().unwrap());
    for unconfirmed in [
        json!({"user_id": CARLOS, "sign_pub": shown["sign_pub"], "emojis_match": false}),
        json!({"user_id": CARLOS, "sign_pub": shown["sign_pub"]}),
        json!({"user_id": CARLOS, "sign_pub": null, "emojis_match": true}),
    ] {
        ana.post(&approve, unconfirmed)
            .await
            .expect_error(409, "space_readmission_unconfirmed");
    }
    let other_key = b64url_encode(&[7; 32]);
    ana.post(
        &approve,
        json!({"user_id": CARLOS, "sign_pub": other_key, "emojis_match": true}),
    )
    .await
    .expect_error(409, "space_request_changed");
    ana.post(
        &approve,
        json!({"user_id": CARLOS, "sign_pub": shown["sign_pub"], "emojis_match": true}),
    )
    .await
    .expect(200);
    settle(&[&ana, &carlos]).await;
    assert_eq!(carlos.get(&join_path).await.expect(200)["state"], "completed");
    assert_eq!(ana.member(&space, CARLOS).await["verified"], false);
    let ended = ana
        .get(&format!("/spaces/{space}/invites/{}", invite["id"].as_str().unwrap()))
        .await
        .expect(200);
    assert_eq!(
        (&ended["outcome"]["result"], &ended["outcome"]["readmission"]),
        (&json!("granted"), &json!(true))
    );
}
