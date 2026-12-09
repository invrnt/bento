//! The Telethon session formats must keep loading for installs upgraded from earlier Bento versions: the key store
//! holds a Telethon
//! `StringSession` (`telegram.session`) and older installs a Telethon SQLite `.session` file. The fixtures are
//! built here byte by byte exactly as Telethon 1.x lays them out (`StringSession.save` packs
//! `struct.pack(">B{4|16}sH256s", dc_id, ip, port, auth_key)`, `SQLiteSession` keeps a `sessions` table at schema
//! version 7), and the literals were produced by that `struct.pack` expression.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE;

use bento_adapters::telegram_mtproto::client::MtprotoClient;
use bento_adapters::telegram_mtproto::session_string::{
    AUTH_KEY_BYTES, SessionStringError, TelethonSession, decode_string_session, encode_string_session,
    import_telethon_sqlite,
};

use crate::support::options;

/// `'1' + urlsafe_b64encode(struct.pack('>B4sH256s', 2, inet_aton('149.154.167.51'), 443, bytes(range(256))))`.
const TELETHON_V4: &str = "1ApWapzMBuwABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj9AQUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVpbXF1eX2BhYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ent8fX5_gIGCg4SFhoeIiYqLjI2Oj5CRkpOUlZaXmJmam5ydnp-goaKjpKWmp6ipqqusra6vsLGys7S1tre4ubq7vL2-v8DBwsPExcbHyMnKy8zNzs_Q0dLT1NXW19jZ2tvc3d7f4OHi4-Tl5ufo6err7O3u7_Dx8vP09fb3-Pn6-_z9_v8=";

/// The same with `'>B16sH256s'`, DC 4 at `2001:67c:4e8:f004::a`, key `bytes(255 - i for i in range(256))`.
const TELETHON_V6: &str = "1BCABBnwE6PAEAAAAAAAAAAoBu__-_fz7-vn49_b19PPy8fDv7u3s6-rp6Ofm5eTj4uHg397d3Nva2djX1tXU09LR0M_OzczLysnIx8bFxMPCwcC_vr28u7q5uLe2tbSzsrGwr66trKuqqainpqWko6KhoJ-enZybmpmYl5aVlJOSkZCPjo2Mi4qJiIeGhYSDgoGAf359fHt6eXh3dnV0c3JxcG9ubWxramloZ2ZlZGNiYWBfXl1cW1pZWFdWVVRTUlFQT05NTEtKSUhHRkVEQ0JBQD8-PTw7Ojk4NzY1NDMyMTAvLi0sKyopKCcmJSQjIiEgHx4dHBsaGRgXFhUUExIREA8ODQwLCgkIBwYFBAMCAQA=";

fn ascending_key() -> [u8; AUTH_KEY_BYTES] {
    std::array::from_fn(|index| index as u8)
}

fn descending_key() -> [u8; AUTH_KEY_BYTES] {
    std::array::from_fn(|index| 255 - index as u8)
}

/// `struct.pack('>B{4|16}sH256s', ...)` written out by hand.
fn telethon_pack(dc_id: u8, address: IpAddr, port: u16, key: &[u8; AUTH_KEY_BYTES]) -> Vec<u8> {
    let mut raw = vec![dc_id];
    match address {
        IpAddr::V4(ip) => raw.extend_from_slice(&ip.octets()),
        IpAddr::V6(ip) => raw.extend_from_slice(&ip.octets()),
    }
    raw.extend_from_slice(&port.to_be_bytes());
    raw.extend_from_slice(key);
    raw
}

fn telethon_string(raw: &[u8]) -> String {
    format!("1{}", URL_SAFE.encode(raw))
}

fn v4_address() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(149, 154, 167, 51))
}

fn v6_address() -> IpAddr {
    IpAddr::V6("2001:67c:4e8:f004::a".parse::<Ipv6Addr>().unwrap())
}

#[test]
fn a_telethon_string_session_loads_bit_exact() {
    let raw = telethon_pack(2, v4_address(), 443, &ascending_key());
    assert_eq!(raw.len(), 263);
    let fixture = telethon_string(&raw);
    assert_eq!(fixture, TELETHON_V4, "the fixture is what Telethon writes");

    let loaded = decode_string_session(TELETHON_V4).unwrap().unwrap();
    assert_eq!(loaded.dc_id, 2);
    assert_eq!(loaded.server_address, v4_address());
    assert_eq!(loaded.port, 443);
    assert_eq!(loaded.auth_key, ascending_key());
    assert_eq!(encode_string_session(&loaded), TELETHON_V4, "saved back byte for byte");
    // Surrounding whitespace (a hand-edited key file) does not change the session.
    assert_eq!(
        decode_string_session(&format!("  {TELETHON_V4}\n")).unwrap().unwrap(),
        loaded
    );
}

#[test]
fn an_ipv6_telethon_string_session_loads_bit_exact() {
    let raw = telethon_pack(4, v6_address(), 443, &descending_key());
    assert_eq!(raw.len(), 275);
    assert_eq!(telethon_string(&raw), TELETHON_V6);

    let loaded = decode_string_session(TELETHON_V6).unwrap().unwrap();
    assert_eq!(
        (loaded.dc_id, loaded.server_address, loaded.port),
        (4, v6_address(), 443)
    );
    assert_eq!(loaded.auth_key, descending_key());
    assert_eq!(encode_string_session(&loaded), TELETHON_V6);
}

#[test]
fn unpadded_and_damaged_telethon_strings() {
    // Some tools strip the `=` padding; Telethon's decoder re-pads, so must this one.
    let unpadded = TELETHON_V4.trim_end_matches('=');
    assert_ne!(unpadded, TELETHON_V4);
    assert_eq!(
        decode_string_session(unpadded).unwrap().unwrap().auth_key,
        ascending_key()
    );
    assert_eq!(decode_string_session("").unwrap(), None);
    assert_eq!(
        decode_string_session(&TELETHON_V4.replacen('1', "2", 1)).unwrap_err(),
        SessionStringError::Version
    );
    // One byte short of the IPv4 layout.
    let short = telethon_string(&telethon_pack(2, v4_address(), 443, &ascending_key())[..262]);
    assert_eq!(decode_string_session(&short).unwrap_err(), SessionStringError::Length);
}

#[tokio::test]
async fn a_client_built_from_a_telethon_session_keeps_its_dc_and_auth_key() {
    let client = MtprotoClient::new(TELETHON_V4, options()).unwrap();
    assert_eq!(client.home_dc_id(), 2);
    assert!(!client.is_connected(), "building a client never connects");
    assert_eq!(
        client.save_session(),
        TELETHON_V4,
        "the saved session is the Telethon string, unchanged"
    );

    let v6 = MtprotoClient::new(TELETHON_V6, options()).unwrap();
    assert_eq!(v6.home_dc_id(), 4);
    let saved = decode_string_session(&v6.save_session()).unwrap().unwrap();
    assert_eq!((saved.dc_id, saved.auth_key), (4, descending_key()));
    let ipv6 = MtprotoClient::new(
        TELETHON_V6,
        bento_adapters::telegram_mtproto::client::ClientOptions {
            use_ipv6: true,
            ..options()
        },
    )
    .unwrap();
    assert_eq!(ipv6.save_session(), TELETHON_V6);

    let fresh = MtprotoClient::new("", options()).unwrap();
    assert_eq!(
        fresh.save_session(),
        "",
        "no auth key yet: Telethon saved an empty string"
    );
}

/// Telethon 1.x `SQLiteSession` schema (`CURRENT_VERSION = 7`), created as `_create_table` does.
fn telethon_sqlite(path: &std::path::Path) -> rusqlite::Connection {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .execute_batch(
            "create table version (version integer primary key);
             create table sessions (dc_id integer primary key, server_address text, port integer, auth_key blob, \
             takeout_id integer);
             create table entities (id integer primary key, hash integer not null, username text, phone integer, \
             name text, date integer);
             create table sent_files (md5_digest blob, file_size integer, type integer, id integer, hash integer, \
             primary key(md5_digest, file_size, type));
             create table update_state (id integer primary key, pts integer, qts integer, date integer, seq integer);
             insert into version values (7);",
        )
        .unwrap();
    connection
}

#[test]
fn a_telethon_sqlite_session_file_imports_bit_exact() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bento.session");
    let connection = telethon_sqlite(&path);
    // `SQLiteSession._update_session_table`: delete, then one row for the current DC.
    connection.execute("delete from sessions", []).unwrap();
    connection
        .execute(
            "insert or replace into sessions values (?,?,?,?,?)",
            rusqlite::params![2, "149.154.167.51", 443, ascending_key().to_vec(), Option::<i64>::None],
        )
        .unwrap();
    connection
        .execute(
            "insert into entities values (?,?,?,?,?,?)",
            rusqlite::params![777000, 12345, "ana", 573001234512_i64, "Ana", 1_700_000_000],
        )
        .unwrap();
    connection
        .execute("insert into update_state values (0, 10, 0, 1700000000, 3)", [])
        .unwrap();
    drop(connection);

    let imported = import_telethon_sqlite(&path).unwrap();
    assert_eq!(
        imported,
        TelethonSession {
            dc_id: 2,
            server_address: v4_address(),
            port: 443,
            auth_key: ascending_key(),
        }
    );
    // Imported into the key store format, it is the same session earlier Bento versions stored.
    assert_eq!(encode_string_session(&imported), TELETHON_V4);
}

#[test]
fn an_ipv6_telethon_sqlite_session_imports() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("v6.session");
    let connection = telethon_sqlite(&path);
    connection
        .execute(
            "insert or replace into sessions values (?,?,?,?,?)",
            rusqlite::params![
                4,
                "2001:67c:4e8:f004::a",
                443,
                descending_key().to_vec(),
                Option::<i64>::None
            ],
        )
        .unwrap();
    drop(connection);
    assert_eq!(
        encode_string_session(&import_telethon_sqlite(&path).unwrap()),
        TELETHON_V6
    );
}

#[test]
fn a_telethon_sqlite_session_without_an_auth_key_is_empty() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fresh.session");
    let connection = telethon_sqlite(&path);
    // Telethon writes `b''` for the auth key before the first authorization.
    connection
        .execute(
            "insert or replace into sessions values (?,?,?,?,?)",
            rusqlite::params![2, "149.154.167.51", 443, Vec::<u8>::new(), Option::<i64>::None],
        )
        .unwrap();
    drop(connection);
    assert_eq!(import_telethon_sqlite(&path).unwrap_err(), SessionStringError::Empty);
    assert_eq!(
        import_telethon_sqlite(&directory.path().join("missing.session")).unwrap_err(),
        SessionStringError::Sqlite
    );
}
