//! The fake Telegram reads its two-step-verification switch (`BENTO_FAKE_TELEGRAM_2FA`) from the process
//! environment, so this test has a binary of its own and sets the variable before anything else runs.

mod common;

use serde_json::json;

use bento_adapters::fake_telegram::{FAKE_LOGIN_CODE, FAKE_PASSWORD};
use common::{App, real_settings, serial};

#[allow(unsafe_code)]
fn enable_two_factor() {
    // SAFETY: the only test of this binary calls it first, before the app (or anything reading the environment)
    // exists; the runtime's worker threads do not read the environment.
    unsafe { std::env::set_var("BENTO_FAKE_TELEGRAM_2FA", "1") };
}

#[tokio::test]
async fn account_phone_code_and_password_errors() {
    enable_two_factor();
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(real_settings(&dir.path().join("desk"), &dir.path().join("cloud")));
    let mut bodies: Vec<String> = Vec::new();

    let expired = app.post_json("/api/account/login/code", json!({"code": "12345"})).await;
    bodies.push(expired.text());
    expired.expect_error(409, "telegram_login_expired");
    let code_step = app
        .post_json("/api/account/login/phone", json!({"phone": "+57 300 000 0001"}))
        .await;
    bodies.push(code_step.text());
    let code_step = code_step.expect(200);
    assert_eq!(code_step["step"], "code_required");
    assert_eq!(code_step["code_length"], FAKE_LOGIN_CODE.len());
    assert_eq!(code_step["code_delivery"], "app");
    let account = app.get("/api/account").await;
    bodies.push(account.text());
    assert_eq!(account.expect(200)["code_length"], FAKE_LOGIN_CODE.len());
    let wrong = app.post_json("/api/account/login/code", json!({"code": "99999"})).await;
    bodies.push(wrong.text());
    let wrong = wrong.expect(200);
    assert_eq!(wrong["step"], "code_required");
    assert_eq!(wrong["error"]["code"], "telegram_code_invalid");
    assert_eq!(wrong["code_length"], FAKE_LOGIN_CODE.len());
    let password = app
        .post_json("/api/account/login/code", json!({"code": FAKE_LOGIN_CODE}))
        .await;
    bodies.push(password.text());
    let password = password.expect(200);
    assert_eq!(password["step"], "password_required");
    assert_eq!(password["password_hint"], "demo");
    let bad = app
        .post_json("/api/account/login/password", json!({"password": "hunter2-hunter2"}))
        .await;
    bodies.push(bad.text());
    assert_eq!(bad.json()["error"]["code"], "telegram_password_invalid");
    assert!(!bad.text().contains("hunter2"));
    let too_long = app
        .post_json("/api/account/login/password", json!({"password": "p".repeat(300)}))
        .await;
    bodies.push(too_long.text());
    assert_eq!(too_long.code(), 400);
    assert!(!too_long.text().contains("ppppp"));

    let authorized = app
        .post_json("/api/account/login/password", json!({"password": FAKE_PASSWORD}))
        .await;
    bodies.push(authorized.text());
    assert_eq!(authorized.expect(200)["step"], "authorized");
    for body in bodies {
        assert!(
            !body.contains(FAKE_PASSWORD) && !body.contains(FAKE_LOGIN_CODE),
            "{body}"
        );
    }
}
