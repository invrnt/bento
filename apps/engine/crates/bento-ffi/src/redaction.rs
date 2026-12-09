//! Port of `bento/interfaces/android/redaction.py`.
//!
//! Redacted engine logs on Android (`architecture/android-runtime.md` §3, §10).
//!
//! `tracing` events go to a rotating file in `noBackupFilesDir/logs`. Debug builds also mirror to logcat (stderr on
//! other hosts; Chaquopy routed Python's stderr to logcat); release builds never do. Every formatted event passes through [`redact`], which removes the registered secrets (API
//! tokens, server keys, wrapping key, and whatever a service [`register`]s while it is live), bearer tokens,
//! key-like strings, pairing codes and join-link codes, phone numbers, login codes and passwords.
//!
//! [`install_early`] (called first thing in `warm_up`, before the log directory is known) buffers redacted events in
//! memory so nothing reaches stderr (logcat); [`install`] flushes them into the file.
//!
//! Rust differences: there is no `sys.stdout`/`sys.stderr` to capture (the engine never prints; native output is
//! not redirected), and the global `tracing` subscriber cannot be removed, so [`uninstall`] detaches its sinks
//! instead (later events are dropped, as no handler is left).

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use regex::{Captures, Regex};
use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

pub const LOG_FILE: &str = "engine.log";
pub const LOG_MAX_BYTES: u64 = 1_000_000;
pub const LOG_BACKUPS: u32 = 3;
pub const EARLY_CAPACITY: usize = 500;
const REDACTED: &str = "<redacted>";

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("static redaction pattern")
}

static BEARER: Lazy<Regex> = Lazy::new(|| pattern(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]+"));
static KEY_LIKE: Lazy<Regex> = Lazy::new(|| pattern(r"[A-Za-z0-9_-]{40,}"));
static PHONE: Lazy<Regex> = Lazy::new(|| pattern(r"\+\s?\d(?:[\d\s().-]{5,18})\d"));
/// `phone=573001234567`, `"phone": "300 123 4567"`, `phone_number: +57 300...` (no leading + needed in context).
static PHONE_CONTEXT: Lazy<Regex> = Lazy::new(|| {
    pattern(r#"(?i)(\b(?:phone|phone_number|phonenumber|tel|msisdn)\b["']?\s*[=:]\s*["']?)\+?\d[\d\s().-]{5,18}\d"#)
});
/// Join links (`bento://join?v=1&c=...`, `https://host/join#c=...`).
static JOIN_CODE: Lazy<Regex> = Lazy::new(|| pattern(r#"(?i)([?#&;]c=)[^&#\s"']+"#));
/// Pairing codes: 3 groups of 4 Crockford characters, `-` or no separator (any case), or space-separated uppercase.
static PAIRING_CODE: Lazy<Regex> =
    Lazy::new(|| pattern(r"(?i:\b[0-9a-z]{4}-?[0-9a-z]{4}-?[0-9a-z]{4}\b)|\b[0-9A-Z]{4} [0-9A-Z]{4} [0-9A-Z]{4}\b"));
/// 2FA passwords named in context: `password=hunter2`, `"passwd": "..."`.
static PASSWORD_CONTEXT: Lazy<Regex> = Lazy::new(|| {
    pattern(r#"(?i)(\b(?:password|passwd|pwd|passphrase|2fa|two_factor|srp)\b["']?\s*[=:]\s*["']?)[^\s"',;&]+"#)
});
/// Login and pairing codes named in context (`code=12345`, `pairing_code: 7KQ2...`); error codes such as
/// `code=relay_closed` carry no digit and stay readable.
static CODE_CONTEXT: Lazy<Regex> = Lazy::new(|| {
    pattern(r#"(?i)(\b(?:code|login_code|phone_code|pairing_code)\b["']?\s*[=:]\s*["']?)[^\s"',;&]*\d[^\s"',;&]*"#)
});
/// Telegram login codes in prose: "login code 12345", "code is 12345".
static CODE_PROSE: Lazy<Regex> = Lazy::new(|| pattern(r"(?i)(\bcode\b\D{0,12}?)\b\d{5,6}\b"));

/// Compile every pattern now (the engine's `warm_up` does it so the first log line pays nothing).
pub fn warm_patterns() {
    for regex in [
        &BEARER,
        &KEY_LIKE,
        &PHONE,
        &PHONE_CONTEXT,
        &JOIN_CODE,
        &PAIRING_CODE,
        &PASSWORD_CONTEXT,
        &CODE_CONTEXT,
        &CODE_PROSE,
    ] {
        Lazy::force(regex);
    }
}

#[derive(Default)]
struct State {
    secrets: Vec<String>,
    sink: Option<Sink>,
    early: Option<VecDeque<String>>,
}

struct Sink {
    file: RotatingFile,
    mirror: bool,
}

static STATE: Lazy<Mutex<State>> = Lazy::new(|| Mutex::new(State::default()));
/// The global subscriber is set once per process; `try_init` fails when another one already exists.
static SUBSCRIBER: Lazy<bool> = Lazy::new(|| {
    tracing_subscriber::fmt()
        .with_writer(RedactingMakeWriter)
        .with_max_level(Level::INFO)
        .with_ansi(false)
        .with_target(true)
        .try_init()
        .is_ok()
});

pub fn redact(text: &str) -> String {
    let mut secrets = STATE.lock().secrets.clone();
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    let mut text = text.to_owned();
    for secret in &secrets {
        text = text.replace(secret.as_str(), REDACTED);
    }
    let keep_prefix = |caps: &Captures<'_>| format!("{}{REDACTED}", &caps[1]);
    text = BEARER.replace_all(&text, keep_prefix).into_owned();
    text = KEY_LIKE.replace_all(&text, REDACTED).into_owned();
    text = JOIN_CODE.replace_all(&text, keep_prefix).into_owned();
    text = PASSWORD_CONTEXT.replace_all(&text, keep_prefix).into_owned();
    text = CODE_CONTEXT.replace_all(&text, keep_prefix).into_owned();
    text = CODE_PROSE.replace_all(&text, keep_prefix).into_owned();
    text = PHONE_CONTEXT
        .replace_all(&text, |caps: &Captures<'_>| format!("{}<phone>", &caps[1]))
        .into_owned();
    text = PHONE.replace_all(&text, "<phone>").into_owned();
    PAIRING_CODE
        .replace_all(&text, |caps: &Captures<'_>| pairing_code(&caps[0]))
        .into_owned()
}

fn pairing_code(value: &str) -> String {
    // A random 12-character code virtually always mixes digits and letters; plain words and numbers are kept.
    if value.chars().any(|c| c.is_ascii_digit()) && value.chars().any(|c| c.is_alphabetic()) {
        REDACTED.to_owned()
    } else {
        value.to_owned()
    }
}

/// Redact `secrets` from every later record (a live pairing code, login code, 2FA password, API token).
pub fn register<I, S>(secrets: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut state = STATE.lock();
    for secret in secrets {
        let secret = secret.as_ref();
        if !secret.is_empty() && !state.secrets.iter().any(|known| known == secret) {
            state.secrets.push(secret.to_owned());
        }
    }
}

/// Stop tracking `secrets` once they are dead (rotated tokens, finished pairing sessions).
pub fn unregister<I, S>(secrets: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let dead: Vec<String> = secrets.into_iter().map(|secret| secret.as_ref().to_owned()).collect();
    STATE.lock().secrets.retain(|secret| !dead.contains(secret));
}

/// Before [`install`]: buffer redacted records in memory so none reaches stderr (logcat).
pub fn install_early() {
    {
        let mut state = STATE.lock();
        if state.sink.is_some() || state.early.is_some() {
            return;
        }
        state.early = Some(VecDeque::with_capacity(EARLY_CAPACITY));
    }
    Lazy::force(&SUBSCRIBER);
}

/// Route `tracing` events to a redacted rotating file; idempotent. Returns the log path.
pub fn install(log_dir: &Path, mirror: bool, secrets: &[String]) -> io::Result<PathBuf> {
    fs::create_dir_all(log_dir)?;
    let path = log_dir.join(LOG_FILE);
    register(secrets);
    {
        let mut state = STATE.lock();
        if state.sink.is_some() {
            return Ok(path);
        }
        let mut sink = Sink {
            file: RotatingFile::open(&path, LOG_MAX_BYTES, LOG_BACKUPS)?,
            mirror,
        };
        if let Some(early) = state.early.take() {
            for line in early {
                sink.write_line(&line);
            }
        }
        state.sink = Some(sink);
    }
    Lazy::force(&SUBSCRIBER);
    Ok(path)
}

/// Detach the sinks and forget the secrets (tests; a real process keeps them until it dies).
pub fn uninstall() {
    let mut state = STATE.lock();
    if let Some(sink) = state.sink.as_mut() {
        let _ = sink.file.flush();
    }
    *state = State::default();
}

/// Whether the redacting subscriber is the process's global `tracing` subscriber.
pub fn subscriber_installed() -> bool {
    *SUBSCRIBER
}

/// Hand one formatted event to the active sink (or the early buffer); the text is redacted first.
pub fn dispatch(formatted: &str) {
    let formatted = formatted.trim_end_matches('\n');
    if formatted.trim().is_empty() {
        return;
    }
    let line = redact(formatted);
    let mut state = STATE.lock();
    if let Some(sink) = state.sink.as_mut() {
        sink.write_line(&line);
    } else if let Some(early) = state.early.as_mut() {
        if early.len() >= EARLY_CAPACITY {
            early.pop_front();
        }
        early.push_back(line);
    }
}

impl Sink {
    fn write_line(&mut self, line: &str) {
        // Logging must never fail the caller; a full disk drops the line.
        let _ = self.file.write_line(line);
        if self.mirror {
            mirror_line(line);
        }
    }
}

/// Logcat tag of the mirrored engine log (debug builds).
pub const LOGCAT_TAG: &str = "bento-engine";

/// The Android log priority of a formatted line (`ERROR` 6, `WARN` 5, else `INFO` 4), read from its level field.
pub fn logcat_priority(line: &str) -> i32 {
    // `<timestamp> <LEVEL> <target>: <message>`: the level is one of the first tokens, never the message.
    line.split_whitespace()
        .take(2)
        .find_map(|token| match token {
            "ERROR" => Some(6),
            "WARN" => Some(5),
            _ => None,
        })
        .unwrap_or(4)
}

#[cfg(target_os = "android")]
fn mirror_line(line: &str) {
    use std::ffi::{CString, c_char, c_int};

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    let (Ok(tag), Ok(text)) = (CString::new(LOGCAT_TAG), CString::new(line.replace('\0', " "))) else {
        return;
    };
    // SAFETY: both pointers are valid NUL-terminated strings that outlive the call; liblog copies them.
    unsafe {
        __android_log_write(logcat_priority(line), tag.as_ptr(), text.as_ptr());
    }
}

#[cfg(not(target_os = "android"))]
fn mirror_line(line: &str) {
    let _ = writeln!(io::stderr(), "{line}");
}

/// `MakeWriter` for the global subscriber: each event is formatted into one buffer, redacted and dispatched once.
#[derive(Debug, Clone, Copy, Default)]
pub struct RedactingMakeWriter;

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter { buffer: Vec::new() }
    }
}

/// Collects the bytes of one formatted event; dispatches them on flush or drop.
pub struct RedactingWriter {
    buffer: Vec<u8>,
}

impl Write for RedactingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            let text = String::from_utf8_lossy(&self.buffer).into_owned();
            self.buffer.clear();
            dispatch(&text);
        }
        Ok(())
    }
}

impl Drop for RedactingWriter {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

/// Size-based rotation like `logging.handlers.RotatingFileHandler`: `engine.log`, `engine.log.1` … `.N`.
struct RotatingFile {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
    backups: u32,
}

impl RotatingFile {
    fn open(path: &Path, max_bytes: u64, backups: u32) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path: path.to_owned(),
            file,
            size,
            max_bytes,
            backups,
        })
    }

    fn write_line(&mut self, line: &str) -> io::Result<()> {
        let record = format!("{line}\n");
        if self.max_bytes > 0 && self.size + record.len() as u64 >= self.max_bytes && self.size > 0 {
            self.rotate()?;
        }
        self.file.write_all(record.as_bytes())?;
        self.size += record.len() as u64;
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        if self.backups > 0 {
            for index in (1..self.backups).rev() {
                let source = self.backup(index);
                if source.exists() {
                    let target = self.backup(index + 1);
                    let _ = fs::remove_file(&target);
                    fs::rename(&source, &target)?;
                }
            }
            let first = self.backup(1);
            let _ = fs::remove_file(&first);
            fs::rename(&self.path, &first)?;
        }
        self.file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        self.size = 0;
        Ok(())
    }

    fn backup(&self, index: u32) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Serializes the tests of this crate that touch the global redaction state.
#[cfg(test)]
pub(crate) static TEST_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

#[cfg(test)]
mod tests {
    use super::*;

    struct Clean;
    impl Drop for Clean {
        fn drop(&mut self) {
            uninstall();
        }
    }

    #[test]
    fn redact_removes_secrets_bearer_tokens_keys_and_phones() {
        let _guard = TEST_LOCK.lock();
        let _clean = Clean;
        let dir = tempfile::tempdir().unwrap();
        install(dir.path(), false, &["s3cret-token-value".to_owned()]).unwrap();
        let text = redact(&format!(
            "GET /api/health Authorization: Bearer abc.def-123 token=s3cret-token-value key={} +573001234567",
            "A".repeat(43)
        ));
        assert!(!text.contains("abc.def-123"));
        assert!(!text.contains("s3cret-token-value"));
        assert!(!text.contains(&"A".repeat(43)));
        assert!(!text.contains("+573001234567"));
        assert!(text.contains("GET /api/health"));
    }

    #[test]
    fn sec06_redaction_removes_pairing_codes() {
        let _guard = TEST_LOCK.lock();
        for (text, code) in [
            ("pairing join failed for code 7KQ2-M9XA-4TZP", "7KQ2-M9XA-4TZP"),
            ("pairing join failed for 7kq2-m9xa-4tzp", "7kq2-m9xa-4tzp"),
            ("parsed 7KQ2M9XA4TZP from the QR", "7KQ2M9XA4TZP"),
            ("typed 7KQ2 M9XA 4TZP", "7KQ2 M9XA 4TZP"),
            ("open bento://join?v=1&c=7KQ2-M9XA-4TZP&h=x", "7KQ2-M9XA-4TZP"),
            ("open https://bento.example/join#c=ZZZZZZZZZZZZ", "ZZZZZZZZZZZZ"),
            ("join pairing_code=ABCDEFGH1JKM", "ABCDEFGH1JKM"),
        ] {
            assert!(!redact(text).contains(code), "{text}");
        }
        // Words, numbers and error codes stay readable.
        let kept = "pairing failed code=relay_closed after 1234 ms for successfully";
        assert_eq!(redact(kept), kept);
    }

    #[test]
    fn sec06_redaction_removes_phone_numbers_with_and_without_plus() {
        let _guard = TEST_LOCK.lock();
        for (text, phone) in [
            ("send_code_request phone=573001234567", "573001234567"),
            (r#"payload {"phone": "300 123 4567"}"#, "300 123 4567"),
            ("phone_number: 3001234567", "3001234567"),
            ("calling +57 300 123 4567", "300 123 4567"),
            ("calling +573001234567", "573001234567"),
        ] {
            assert!(!redact(text).contains(phone), "{text}");
        }
    }

    #[test]
    fn sec06_redaction_removes_login_codes_and_2fa_passwords() {
        let _guard = TEST_LOCK.lock();
        for (text, secret) in [
            ("sign_in code=12345", "12345"),
            ("Telegram login code 54321 rejected", "54321"),
            ("the code is 678901", "678901"),
            ("check_password password=hunter2!", "hunter2!"),
            ("{'password': 'correct horse'}", "correct"),
            ("2fa: s3cr3t", "s3cr3t"),
        ] {
            assert!(!redact(text).contains(secret), "{text}");
        }
    }

    #[test]
    fn sec06_registered_secrets_are_redacted_until_unregistered() {
        let _guard = TEST_LOCK.lock();
        let _clean = Clean;
        register(["live-login-secret"]);
        assert!(!redact("value live-login-secret").contains("live-login-secret"));
        unregister(["live-login-secret"]);
        assert!(redact("value live-login-secret").contains("live-login-secret"));
    }

    #[test]
    fn longer_secrets_are_replaced_first() {
        let _guard = TEST_LOCK.lock();
        let _clean = Clean;
        register(["abc", "abcdef-secret"]);
        assert_eq!(redact("x abcdef-secret y"), "x <redacted> y");
    }

    #[test]
    fn sec06_early_records_are_buffered_redacted_and_flushed_on_install() {
        let _guard = TEST_LOCK.lock();
        let _clean = Clean;
        let dir = tempfile::tempdir().unwrap();
        install_early();
        dispatch("warm-up saw phone=573001234567 and Bearer abcdef\n");
        let path = install(&dir.path().join("logs"), false, &[]).unwrap();
        let content = fs::read_to_string(path).unwrap();
        assert!(content.contains("warm-up saw"));
        assert!(!content.contains("573001234567") && !content.contains("abcdef"));
    }

    #[test]
    fn install_is_idempotent_and_writes_redacted_lines() {
        let _guard = TEST_LOCK.lock();
        let _clean = Clean;
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let path = install(&logs, false, &["hunter2-token".to_owned()]).unwrap();
        assert_eq!(install(&logs, false, &[]).unwrap(), path);
        let mut writer = RedactingMakeWriter.make_writer();
        writer.write_all(b"WARN bento.test: token is hunter2-token\n").unwrap();
        drop(writer);
        dispatch("ERROR bento.test: crashed: RuntimeError: boom hunter2-token");
        uninstall();
        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("hunter2-token"));
        assert!(content.contains("token is <redacted>"));
        assert!(content.contains("RuntimeError: boom <redacted>"));
        // Detached: later events reach no file.
        dispatch("after uninstall");
        assert!(!fs::read_to_string(&path).unwrap().contains("after uninstall"));
    }

    #[test]
    fn early_buffer_keeps_the_newest_records() {
        let _guard = TEST_LOCK.lock();
        let _clean = Clean;
        install_early();
        for index in 0..EARLY_CAPACITY + 10 {
            dispatch(&format!("line {index}"));
        }
        let state = STATE.lock();
        let early = state.early.as_ref().unwrap();
        assert_eq!(early.len(), EARLY_CAPACITY);
        assert_eq!(early.front().unwrap(), "line 10");
    }

    #[test]
    fn logcat_priority_follows_the_event_level() {
        assert_eq!(logcat_priority("2026-12-08T10:00:00Z ERROR bento.worker: crashed"), 6);
        assert_eq!(logcat_priority("2026-12-08T10:00:00Z  WARN bento.android.engine: x"), 5);
        assert_eq!(
            logcat_priority("2026-12-08T10:00:00Z  INFO bento.worker: ERROR later in the text is ignored"),
            4
        );
    }

    #[test]
    fn rotating_file_keeps_the_configured_backups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOG_FILE);
        let mut file = RotatingFile::open(&path, 64, 2).unwrap();
        for index in 0..40 {
            file.write_line(&format!("record number {index:04}")).unwrap();
        }
        file.flush().unwrap();
        assert!(path.exists());
        assert!(dir.path().join("engine.log.1").exists());
        assert!(dir.path().join("engine.log.2").exists());
        assert!(!dir.path().join("engine.log.3").exists());
        assert!(fs::metadata(&path).unwrap().len() < 64);
    }
}
