//! Port of `bento/adapters/process_secrets.py`.
//!
//! Process-private holder for secrets the desktop host hands to a sidecar through its environment.
//!
//! The sidecar launcher calls [`adopt_environment_secrets`] before anything else runs, which moves the named
//! variables out of the process environment (and therefore out of every child process environment) into this
//! module. Consumers read them with [`get`]; nothing here is ever logged or re-exported.

use std::collections::HashMap;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use zeroize::Zeroize;

static VALUES: Lazy<Mutex<HashMap<String, String>>> = Lazy::new(|| Mutex::new(HashMap::new()));

fn forget(values: &mut HashMap<String, String>, name: &str) {
    if let Some(mut old) = values.remove(name) {
        old.zeroize();
    }
}

fn keep(values: &mut HashMap<String, String>, name: &str, value: String) {
    if let Some(mut old) = values.insert(name.to_string(), value) {
        old.zeroize();
    }
}

/// Remove `names` from `environ` (default: the process environment) and keep the non-blank values here.
///
/// Returns the adopted names. Blank values are removed but not kept, matching how an absent variable is treated.
///
/// With `environ = None` this edits the real process environment, which is only sound before other threads
/// exist: call it first thing in `main`, before the tokio runtime (or any other thread) starts.
pub fn adopt_environment_secrets<I, S>(names: I, environ: Option<&mut HashMap<String, String>>) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut adopted = Vec::new();
    let mut values = VALUES.lock();
    match environ {
        Some(environ) => {
            for name in names {
                let name = name.as_ref();
                if let Some(value) = environ.remove(name) {
                    if !value.trim().is_empty() {
                        keep(&mut values, name, value);
                        adopted.push(name.to_string());
                    }
                }
            }
        }
        None => {
            for name in names {
                let name = name.as_ref();
                let Some(raw) = std::env::var_os(name) else {
                    continue;
                };
                remove_process_variable(name);
                // A non-UTF-8 value cannot be a valid secret; it is removed and treated as absent.
                if let Ok(value) = raw.into_string() {
                    if !value.trim().is_empty() {
                        keep(&mut values, name, value);
                        adopted.push(name.to_string());
                    }
                }
            }
        }
    }
    adopted
}

#[allow(unsafe_code)]
fn remove_process_variable(name: &str) {
    // SAFETY: `remove_var` is unsafe in edition 2024 because another thread may read the environment through libc
    // at the same time. `adopt_environment_secrets(…, None)` is documented to run at process start, before the
    // async runtime or any other thread exists, so nothing reads the environment concurrently.
    unsafe { std::env::remove_var(name) };
}

/// Hold `value` directly (embedded hosts hand secrets over in memory, never through the environment).
///
/// A blank value forgets `name`, matching how [`adopt_environment_secrets`] treats blank variables.
pub fn put(name: &str, value: &str) {
    let mut values = VALUES.lock();
    if value.trim().is_empty() {
        forget(&mut values, name);
    } else {
        keep(&mut values, name, value.to_string());
    }
}

pub fn get(name: &str) -> Option<String> {
    VALUES.lock().get(name).cloned()
}

/// Forget every held secret (tests and controlled shutdown).
pub fn clear() {
    let mut values = VALUES.lock();
    for (_, mut value) in values.drain() {
        value.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The holder is process-global; tests that touch it run one at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn adopted_secrets_leave_the_environment_and_stay_in_process() {
        let _guard = serial();
        clear();
        let mut environ: HashMap<String, String> = [
            ("BENTO_DESKTOP_API_TOKEN", "per-launch-token"),
            ("BENTO_DEVICE_WRAPPING_KEY", "   "),
            ("PATH", "/usr/bin"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();

        let adopted = adopt_environment_secrets(
            ["BENTO_DESKTOP_API_TOKEN", "BENTO_DEVICE_WRAPPING_KEY", "BENTO_ABSENT"],
            Some(&mut environ),
        );

        assert_eq!(adopted, vec!["BENTO_DESKTOP_API_TOKEN".to_string()]);
        assert_eq!(environ, HashMap::from([("PATH".to_string(), "/usr/bin".to_string())]));
        assert_eq!(get("BENTO_DESKTOP_API_TOKEN").as_deref(), Some("per-launch-token"));
        // Blank values count as absent, exactly like an unset variable.
        assert_eq!(get("BENTO_DEVICE_WRAPPING_KEY"), None);
        clear();
        assert_eq!(get("BENTO_DESKTOP_API_TOKEN"), None);
    }

    #[test]
    fn put_keeps_and_blank_forgets() {
        let _guard = serial();
        clear();
        put("BENTO_TEST_PUT_SECRET", "value");
        assert_eq!(get("BENTO_TEST_PUT_SECRET").as_deref(), Some("value"));
        put("BENTO_TEST_PUT_SECRET", "  ");
        assert_eq!(get("BENTO_TEST_PUT_SECRET"), None);
        clear();
    }

    #[cfg(unix)]
    #[test]
    #[allow(unsafe_code)]
    fn adoption_defaults_to_the_real_process_environment() {
        let _guard = serial();
        clear();
        let name = "BENTO_TEST_PROCESS_SECRET_A28";
        // SAFETY: test-only; the variable name is unique to this test and std serializes its own environment
        // accesses. Other tests in this binary do not read it through libc.
        unsafe { std::env::set_var(name, "must-not-be-inherited") };

        adopt_environment_secrets([name], None);

        assert!(std::env::var_os(name).is_none());
        assert_eq!(get(name).as_deref(), Some("must-not-be-inherited"));
        let inherited = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("printf '%s' \"${{{name}-absent}}\""))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&inherited.stdout), "absent");
        clear();
    }
}
