//! Port of `bento/adapters/fake_telegram/people.py`.
//!
//! The fake cloud's accounts: seeded people, `cloud.json` upgrades and account lookups.
//!
//! `cloud.json` version 1 (one implicit account) is upgraded in memory on every read and persisted by the next write
//! (`FakeTelegramCloud::ensure_ready` writes it at once): version 1's account becomes `ana`, its folders become Ana's,
//! and its authorizations and login tokens become Ana's.

use std::collections::HashSet;

use chrono::{DateTime, Duration, TimeZone, Utc};
use once_cell::sync::Lazy;
use serde_json::{Map, Value};

use bento_domain::account::TelegramAccount;

use super::chatstate::{isoformat, json_int};
use super::model::FakePerson;

pub const CLOUD_VERSION: i64 = 2;
pub const DEFAULT_USER_ID: i64 = 777000001;
/// Owner of channels created with `creator=false` (someone else's channel the default account follows).
pub const EXTERNAL_CREATOR_ID: i64 = 777000999;
pub const PHONE_AUTHORIZATION_ID: &str = "auth_phone";
const FIRST_ADDED_USER_ID: i64 = 777000101;

pub(crate) fn seed_date() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 10, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

pub static SEEDED_PEOPLE: Lazy<Vec<FakePerson>> = Lazy::new(|| {
    vec![
        FakePerson {
            user_id: DEFAULT_USER_ID,
            short: "ana".to_owned(),
            name: "Ana Demo".to_owned(),
            username: "anademo".to_owned(),
            phone: "+573000000001".to_owned(),
            contacts: vec![777000002, 777000003],
            photo: true,
        },
        FakePerson {
            user_id: 777000002,
            short: "carlos".to_owned(),
            name: "Carlos Ruiz".to_owned(),
            username: "carlosruiz".to_owned(),
            phone: "+573000000002".to_owned(),
            contacts: vec![DEFAULT_USER_ID, 777000003],
            photo: true,
        },
        FakePerson {
            user_id: 777000003,
            short: "beto".to_owned(),
            name: "Beto Gómez".to_owned(),
            username: "betogomez".to_owned(),
            phone: "+573000000003".to_owned(),
            contacts: vec![DEFAULT_USER_ID],
            photo: true,
        },
        FakePerson {
            user_id: 777000004,
            short: "dani".to_owned(),
            name: "Dani Torres".to_owned(),
            username: "danitorres".to_owned(),
            phone: "+573000000004".to_owned(),
            contacts: vec![],
            photo: false,
        },
    ]
});

fn phone_device(user_id: i64) -> (&'static str, &'static str, &'static str) {
    match user_id {
        DEFAULT_USER_ID => ("Pixel 8", "Android 15", "Telegram Android 11.4"),
        777000002 => ("iPhone 15", "iOS 18.1", "Telegram iOS 11.4"),
        777000003 => ("Galaxy A54", "Android 14", "Telegram Android 11.4"),
        777000004 => ("Moto G84", "Android 14", "Telegram Android 11.4"),
        _ => ("Pixel 7", "Android 14", "Telegram Android 11.4"),
    }
}

pub static FAKE_USER: Lazy<TelegramAccount> = Lazy::new(|| TelegramAccount {
    user_id: DEFAULT_USER_ID,
    display_name: "Ana Demo".to_owned(),
    username: Some("anademo".to_owned()),
    phone_masked: Some("+57 ••• ••• 01".to_owned()),
    premium: false,
});

/// The simulated phone of each account (it approves that account's QR logins).
pub fn phone_authorization_id(user_id: i64) -> String {
    if user_id == DEFAULT_USER_ID {
        PHONE_AUTHORIZATION_ID.to_owned()
    } else {
        format!("{PHONE_AUTHORIZATION_ID}_{user_id}")
    }
}

pub fn person_json(person: &FakePerson) -> Map<String, Value> {
    let mut record = Map::new();
    record.insert("short".to_owned(), Value::from(person.short.clone()));
    record.insert("name".to_owned(), Value::from(person.name.clone()));
    record.insert("username".to_owned(), Value::from(person.username.clone()));
    record.insert("phone".to_owned(), Value::from(person.phone.clone()));
    record.insert("contacts".to_owned(), Value::from(person.contacts.clone()));
    record.insert("photo".to_owned(), Value::Bool(person.photo));
    record.insert("folders".to_owned(), Value::Object(Map::new()));
    record
}

pub fn person_from_json(user_id: i64, payload: &Map<String, Value>) -> FakePerson {
    FakePerson {
        user_id,
        short: json_text(payload.get("short")),
        name: json_text(payload.get("name")),
        username: json_text(payload.get("username")),
        phone: json_text(payload.get("phone")),
        contacts: payload
            .get("contacts")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(json_int).collect())
            .unwrap_or_default(),
        photo: payload
            .get("photo")
            .map(|value| super::model::truthy(value))
            .unwrap_or(true),
    }
}

/// `str(value or "")`.
fn json_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

pub fn account_of(person: &FakePerson) -> TelegramAccount {
    if person.user_id == DEFAULT_USER_ID {
        return FAKE_USER.clone();
    }
    let digits = digits_of(&person.phone);
    let chars: Vec<char> = digits.chars().collect();
    let phone_masked = if chars.len() >= 4 {
        let head: String = chars[..2].iter().collect();
        let tail: String = chars[chars.len() - 2..].iter().collect();
        Some(format!("+{head} ••• ••• {tail}"))
    } else {
        None
    };
    TelegramAccount {
        user_id: person.user_id,
        display_name: person.name.clone(),
        username: if person.username.is_empty() {
            None
        } else {
            Some(person.username.clone())
        },
        phone_masked,
        premium: false,
    }
}

pub fn phone_authorization(user_id: i64) -> Map<String, Value> {
    let (device_model, platform, app_name) = phone_device(user_id);
    let seed = seed_date();
    let mut record = Map::new();
    record.insert("id".to_owned(), Value::from(phone_authorization_id(user_id)));
    record.insert(
        "hash".to_owned(),
        Value::from(5_550_000_000_000_000_i64 + user_id.rem_euclid(1_000_000)),
    );
    record.insert("device_model".to_owned(), Value::from(device_model));
    record.insert("platform".to_owned(), Value::from(platform));
    record.insert("app_name".to_owned(), Value::from(app_name));
    record.insert(
        "created_at".to_owned(),
        Value::from(isoformat(&(seed - Duration::days(400)))),
    );
    record.insert("last_active_at".to_owned(), Value::from(isoformat(&seed)));
    record.insert("user_id".to_owned(), Value::from(user_id));
    record
}

pub fn new_state() -> Map<String, Value> {
    let mut state = Map::new();
    state.insert("version".to_owned(), Value::from(CLOUD_VERSION));
    state.insert(
        "accounts".to_owned(),
        Value::Object(
            SEEDED_PEOPLE
                .iter()
                .map(|person| (person.user_id.to_string(), Value::Object(person_json(person))))
                .collect(),
        ),
    );
    state.insert(
        "authorizations".to_owned(),
        Value::Array(
            SEEDED_PEOPLE
                .iter()
                .map(|person| Value::Object(phone_authorization(person.user_id)))
                .collect(),
        ),
    );
    state.insert("login_tokens".to_owned(), Value::Object(Map::new()));
    state.insert("invites".to_owned(), Value::Object(Map::new()));
    state.insert("next_channel_seq".to_owned(), Value::from(1));
    state.insert("next_user_seq".to_owned(), Value::from(0));
    state
}

/// Bring a `cloud.json` payload to the current version in place; true when it changed.
pub fn upgrade_state(state: &mut Map<String, Value>) -> bool {
    let version = state.get("version").map(json_int).unwrap_or(1);
    if version >= CLOUD_VERSION {
        return false;
    }
    let mut accounts: Map<String, Value> = SEEDED_PEOPLE
        .iter()
        .map(|person| (person.user_id.to_string(), Value::Object(person_json(person))))
        .collect();
    let folders = match state.remove("folders") {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if let Some(Value::Object(record)) = accounts.get_mut(&DEFAULT_USER_ID.to_string()) {
        record.insert("folders".to_owned(), Value::Object(folders));
    }
    state.remove("user_id");
    let mut authorizations: Vec<Value> = match state.get("authorizations") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    for record in authorizations.iter_mut() {
        if let Value::Object(map) = record {
            map.entry("user_id").or_insert(Value::from(DEFAULT_USER_ID));
        }
    }
    let known: HashSet<String> = authorizations
        .iter()
        .filter_map(|record| record.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    for person in SEEDED_PEOPLE.iter() {
        if person.user_id != DEFAULT_USER_ID && !known.contains(&phone_authorization_id(person.user_id)) {
            authorizations.push(Value::Object(phone_authorization(person.user_id)));
        }
    }
    let mut login_tokens = match state.get("login_tokens") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    for record in login_tokens.values_mut() {
        if let Value::Object(map) = record {
            map.entry("user_id").or_insert(Value::from(DEFAULT_USER_ID));
        }
    }
    let next_channel_seq = state.get("next_channel_seq").map(json_int).unwrap_or(1);
    state.insert("version".to_owned(), Value::from(CLOUD_VERSION));
    state.insert("accounts".to_owned(), Value::Object(accounts));
    state.insert("authorizations".to_owned(), Value::Array(authorizations));
    state.insert("login_tokens".to_owned(), Value::Object(login_tokens));
    state.insert("invites".to_owned(), Value::Object(Map::new()));
    state.insert("next_channel_seq".to_owned(), Value::from(next_channel_seq));
    state.insert("next_user_seq".to_owned(), Value::from(0));
    true
}

pub fn next_user_id(state: &mut Map<String, Value>) -> i64 {
    let sequence = state.get("next_user_seq").map(json_int).unwrap_or(0);
    state.insert("next_user_seq".to_owned(), Value::from(sequence + 1));
    FIRST_ADDED_USER_ID + sequence
}

pub fn digits_of(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

pub fn normalize_short(value: &str) -> String {
    value.trim().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_people_and_masked_phones() {
        let shorts: Vec<&str> = SEEDED_PEOPLE.iter().map(|person| person.short.as_str()).collect();
        assert_eq!(shorts, ["ana", "carlos", "beto", "dani"]);
        assert_eq!(account_of(&SEEDED_PEOPLE[0]), *FAKE_USER);
        let carlos = account_of(&SEEDED_PEOPLE[1]);
        assert_eq!(carlos.display_name, "Carlos Ruiz");
        assert_eq!(carlos.phone_masked.as_deref(), Some("+57 ••• ••• 02"));
        assert_eq!(phone_authorization_id(DEFAULT_USER_ID), "auth_phone");
        assert_eq!(phone_authorization_id(777000002), "auth_phone_777000002");
        assert_eq!(
            phone_authorization(777000002).get("hash"),
            Some(&Value::from(5_550_000_000_000_002_i64))
        );
    }

    #[test]
    fn version_one_state_is_upgraded_in_place() {
        let mut state: Map<String, Value> = serde_json::from_str(
            r#"{"user_id": 777000001, "folders": {"Bento": [-1001000000001]},
                "authorizations": [{"id": "auth_phone", "hash": 1}],
                "login_tokens": {"abc": {"approved_authorization_id": null}}, "next_channel_seq": 4}"#,
        )
        .unwrap();
        assert!(upgrade_state(&mut state));
        assert!(!upgrade_state(&mut state));
        assert_eq!(state["version"], Value::from(2));
        assert_eq!(state["next_channel_seq"], Value::from(4));
        assert_eq!(
            state["accounts"]["777000001"]["folders"]["Bento"][0],
            Value::from(-1001000000001_i64)
        );
        let authorizations = state["authorizations"].as_array().unwrap();
        assert_eq!(authorizations[0]["user_id"], Value::from(DEFAULT_USER_ID));
        assert_eq!(authorizations.len(), 4);
        assert_eq!(state["login_tokens"]["abc"]["user_id"], Value::from(DEFAULT_USER_ID));
        assert!(!state.contains_key("user_id"));
    }

    #[test]
    fn next_user_ids_count_up() {
        let mut state = new_state();
        assert_eq!(next_user_id(&mut state), 777000101);
        assert_eq!(next_user_id(&mut state), 777000102);
        assert_eq!(digits_of("+57 300-000 0001"), "573000000001");
        assert_eq!(normalize_short("  Ana "), "ana");
    }
}
