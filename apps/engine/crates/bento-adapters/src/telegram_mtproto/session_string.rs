//! Telethon session compatibility for grammers.
//!
//! The Python backend keeps this device's Telegram authorization in the key store (`telegram.session`) as a
//! Telethon `StringSession`: `"1" + urlsafe_b64(struct.pack(">B{4|16}sH256s", dc_id, ip, port, auth_key))`.
//! The Rust engine reads that exact value into a grammers [`MemorySession`] (home DC, its address and its
//! 256-byte auth key) and writes the same format back after a login, so devices never sign in again and the
//! Python and Rust engines can open each other's session during the migration.
//!
//! Older installs (and the Telethon CLI) used a SQLite `.session` file (`sessions` table with `dc_id`,
//! `server_address`, `port`, `auth_key`); [`import_telethon_sqlite`] reads it into the same shape.
//!
//! Nothing here logs or formats key material: [`TelethonSession`] has a redacting `Debug`.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use grammers_session::storages::MemorySession;
use grammers_session::types::DcOption;
use grammers_session::{Session as _, SessionData};
use zeroize::Zeroize;

/// Telethon `StringSession` version prefix (`CURRENT_VERSION`).
pub const STRING_SESSION_VERSION: char = '1';
pub const AUTH_KEY_BYTES: usize = 256;

/// The part of a Telethon session that matters to MTProto: one DC with its address and permanent auth key.
#[derive(Clone, PartialEq, Eq)]
pub struct TelethonSession {
    pub dc_id: i32,
    pub server_address: IpAddr,
    pub port: u16,
    pub auth_key: [u8; AUTH_KEY_BYTES],
}

impl fmt::Debug for TelethonSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelethonSession")
            .field("dc_id", &self.dc_id)
            .field("server_address", &self.server_address)
            .field("port", &self.port)
            .field("auth_key", &"<redacted>")
            .finish()
    }
}

impl Drop for TelethonSession {
    fn drop(&mut self) {
        self.auth_key.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionStringError {
    #[error("unsupported Telethon session version")]
    Version,
    #[error("the Telethon session is not valid base64")]
    Encoding,
    #[error("the Telethon session has an unexpected length")]
    Length,
    #[error("the Telethon session file could not be read")]
    Sqlite,
    #[error("the Telethon session file holds no authorization")]
    Empty,
}

/// Parse a Telethon `StringSession`. An empty (or blank) string means "no session" (`Ok(None)`), like
/// `StringSession(None)`.
pub fn decode_string_session(value: &str) -> Result<Option<TelethonSession>, SessionStringError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let mut chars = value.chars();
    if chars.next() != Some(STRING_SESSION_VERSION) {
        return Err(SessionStringError::Version);
    }
    let body = chars.as_str();
    let mut raw = URL_SAFE
        .decode(body)
        .or_else(|_| URL_SAFE_NO_PAD.decode(body.trim_end_matches('=')))
        .map_err(|_| SessionStringError::Encoding)?;
    let ip_len = match raw.len() {
        len if len == 1 + 4 + 2 + AUTH_KEY_BYTES => 4,
        len if len == 1 + 16 + 2 + AUTH_KEY_BYTES => 16,
        _ => {
            raw.zeroize();
            return Err(SessionStringError::Length);
        }
    };
    let dc_id = i32::from(raw[0]);
    let server_address = if ip_len == 4 {
        IpAddr::V4(Ipv4Addr::new(raw[1], raw[2], raw[3], raw[4]))
    } else {
        let mut octets = [0u8; 16];
        octets.copy_from_slice(&raw[1..17]);
        IpAddr::V6(Ipv6Addr::from(octets))
    };
    let port_at = 1 + ip_len;
    let port = u16::from_be_bytes([raw[port_at], raw[port_at + 1]]);
    let mut auth_key = [0u8; AUTH_KEY_BYTES];
    auth_key.copy_from_slice(&raw[port_at + 2..]);
    raw.zeroize();
    Ok(Some(TelethonSession {
        dc_id,
        server_address,
        port,
        auth_key,
    }))
}

/// Telethon `StringSession.save()`: byte-identical to what Python writes (padded URL-safe base64).
pub fn encode_string_session(session: &TelethonSession) -> String {
    let mut raw = Vec::with_capacity(1 + 16 + 2 + AUTH_KEY_BYTES);
    raw.push(u8::try_from(session.dc_id).unwrap_or(0));
    match session.server_address {
        IpAddr::V4(ip) => raw.extend_from_slice(&ip.octets()),
        IpAddr::V6(ip) => raw.extend_from_slice(&ip.octets()),
    }
    raw.extend_from_slice(&session.port.to_be_bytes());
    raw.extend_from_slice(&session.auth_key);
    let encoded = format!("{STRING_SESSION_VERSION}{}", URL_SAFE.encode(&raw));
    raw.zeroize();
    encoded
}

/// Read the authorization of a Telethon SQLite `.session` file (`sessions` table). The first row with an auth
/// key wins, as Telethon only ever keeps one.
pub fn import_telethon_sqlite(path: &Path) -> Result<TelethonSession, SessionStringError> {
    let connection = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| SessionStringError::Sqlite)?;
    let mut statement = connection
        .prepare("SELECT dc_id, server_address, port, auth_key FROM sessions WHERE auth_key IS NOT NULL")
        .map_err(|_| SessionStringError::Sqlite)?;
    let mut rows = statement.query([]).map_err(|_| SessionStringError::Sqlite)?;
    while let Some(row) = rows.next().map_err(|_| SessionStringError::Sqlite)? {
        let dc_id: i64 = row.get(0).map_err(|_| SessionStringError::Sqlite)?;
        let address: String = row.get(1).map_err(|_| SessionStringError::Sqlite)?;
        let port: i64 = row.get(2).map_err(|_| SessionStringError::Sqlite)?;
        let mut key: Vec<u8> = row.get(3).map_err(|_| SessionStringError::Sqlite)?;
        if key.len() != AUTH_KEY_BYTES {
            key.zeroize();
            continue;
        }
        let server_address: IpAddr = address.parse().map_err(|_| SessionStringError::Sqlite)?;
        let mut auth_key = [0u8; AUTH_KEY_BYTES];
        auth_key.copy_from_slice(&key);
        key.zeroize();
        return Ok(TelethonSession {
            dc_id: i32::try_from(dc_id).map_err(|_| SessionStringError::Sqlite)?,
            server_address,
            port: u16::try_from(port).map_err(|_| SessionStringError::Sqlite)?,
            auth_key,
        });
    }
    Err(SessionStringError::Empty)
}

/// A grammers in-memory session holding the Telethon authorization (or a fresh one for `None`).
///
/// The stored address replaces grammers' built-in address for that DC, so the first connection goes exactly
/// where Telethon went; grammers refreshes the DC table from `help.getConfig` afterwards and keeps the key.
pub fn memory_session(telethon: Option<&TelethonSession>) -> MemorySession {
    let mut data = SessionData::default();
    if let Some(telethon) = telethon {
        data.home_dc = telethon.dc_id;
        let mut option = data
            .dc_options
            .get(&telethon.dc_id)
            .cloned()
            .unwrap_or_else(|| DcOption {
                id: telethon.dc_id,
                ipv4: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, telethon.port),
                ipv6: SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, telethon.port, 0, 0),
                auth_key: None,
            });
        match telethon.server_address {
            IpAddr::V4(ip) => {
                option.ipv4 = SocketAddrV4::new(ip, telethon.port);
                if option.ipv6.ip().is_unspecified() {
                    option.ipv6 = SocketAddrV6::new(ip.to_ipv6_mapped(), telethon.port, 0, 0);
                }
            }
            IpAddr::V6(ip) => option.ipv6 = SocketAddrV6::new(ip, telethon.port, 0, 0),
        }
        option.auth_key = Some(telethon.auth_key);
        data.dc_options.insert(option.id, option);
    }
    MemorySession::from(data)
}

/// The Telethon view of a grammers session: its home DC, the address used for it and the permanent auth key.
/// `None` while no auth key exists for the home DC (nothing to save yet).
pub fn telethon_from_memory(session: &MemorySession, prefer_ipv6: bool) -> Option<TelethonSession> {
    let dc_id = session.home_dc_id().ok()?;
    let option = session.dc_option(dc_id).ok()??;
    let auth_key = option.auth_key?;
    let (server_address, port) = if prefer_ipv6 || option.ipv4.ip().is_unspecified() {
        (IpAddr::V6(*option.ipv6.ip()), option.ipv6.port())
    } else {
        (IpAddr::V4(*option.ipv4.ip()), option.ipv4.port())
    };
    Some(TelethonSession {
        dc_id,
        server_address,
        port,
        auth_key,
    })
}

/// `StringSession.save()` of a grammers session; empty when nothing is authorized yet (Telethon saved `""` for
/// a session without an auth key).
pub fn save_memory_session(session: &MemorySession, prefer_ipv6: bool) -> String {
    telethon_from_memory(session, prefer_ipv6)
        .map(|value| encode_string_session(&value))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(address: IpAddr) -> TelethonSession {
        let mut auth_key = [0u8; AUTH_KEY_BYTES];
        for (index, byte) in auth_key.iter_mut().enumerate() {
            *byte = (index * 7 % 251) as u8;
        }
        TelethonSession {
            dc_id: 2,
            server_address: address,
            port: 443,
            auth_key,
        }
    }

    #[test]
    fn string_sessions_round_trip_in_telethon_format() {
        let session = sample(IpAddr::V4(Ipv4Addr::new(149, 154, 167, 51)));
        let encoded = encode_string_session(&session);
        assert!(encoded.starts_with('1'));
        // 263 bytes → 352 base64 chars with one `=` of padding, as Python's `urlsafe_b64encode` writes.
        assert_eq!(encoded.len(), 1 + 352);
        assert!(encoded.ends_with('='));
        assert_eq!(decode_string_session(&encoded).unwrap().unwrap(), session);

        let v6 = sample(IpAddr::V6("2001:67c:4e8:f002::a".parse().unwrap()));
        assert_eq!(decode_string_session(&encode_string_session(&v6)).unwrap().unwrap(), v6);
    }

    #[test]
    fn empty_and_invalid_sessions() {
        assert_eq!(decode_string_session("").unwrap(), None);
        assert_eq!(decode_string_session("   ").unwrap(), None);
        assert_eq!(decode_string_session("2abc").unwrap_err(), SessionStringError::Version);
        assert_eq!(decode_string_session("1!!!").unwrap_err(), SessionStringError::Encoding);
        assert_eq!(decode_string_session("1AAAA").unwrap_err(), SessionStringError::Length);
    }

    #[test]
    fn grammers_session_keeps_the_telethon_authorization() {
        let session = sample(IpAddr::V4(Ipv4Addr::new(149, 154, 167, 51)));
        let memory = memory_session(Some(&session));
        assert_eq!(memory.home_dc_id().unwrap(), 2);
        let option = memory.dc_option(2).unwrap().unwrap();
        assert_eq!(option.ipv4, SocketAddrV4::new(Ipv4Addr::new(149, 154, 167, 51), 443));
        assert_eq!(option.auth_key, Some(session.auth_key));
        assert_eq!(save_memory_session(&memory, false), encode_string_session(&session));

        assert_eq!(save_memory_session(&memory_session(None), false), "");
    }

    #[test]
    fn debug_never_prints_the_key() {
        let rendered = format!("{:?}", sample(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("auth_key: ["));
    }

    #[test]
    fn sqlite_sessions_are_imported() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("bento.session");
        let session = sample(IpAddr::V4(Ipv4Addr::new(149, 154, 167, 51)));
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (dc_id integer primary key, server_address text, port integer, \
                 auth_key blob, takeout_id integer)",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO sessions VALUES (?1, ?2, ?3, ?4, NULL)",
                rusqlite::params![2, "149.154.167.51", 443, session.auth_key.to_vec()],
            )
            .unwrap();
        drop(connection);
        assert_eq!(import_telethon_sqlite(&path).unwrap(), session);
    }
}
