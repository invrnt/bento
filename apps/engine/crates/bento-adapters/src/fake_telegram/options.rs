//! Port of `bento/adapters/fake_telegram/options.py`.

use std::collections::HashMap;

pub const MANUAL_LOGIN_ENV: &str = "BENTO_FAKE_TELEGRAM_MANUAL_LOGIN";
pub const TWO_FACTOR_ENV: &str = "BENTO_FAKE_TELEGRAM_2FA";
pub const SESSION_TOO_NEW_ENV: &str = "BENTO_FAKE_TELEGRAM_SESSION_TOO_NEW";
pub const ACCOUNT_ENV: &str = "BENTO_FAKE_TELEGRAM_ACCOUNT";

pub const FAKE_LOGIN_CODE: &str = "12345";
pub const FAKE_PASSWORD: &str = "bento-demo";
pub const FAKE_PASSWORD_HINT: &str = "demo";

pub fn default_platform() -> String {
    if cfg!(target_os = "linux") || cfg!(target_os = "android") {
        "linux".to_owned()
    } else if cfg!(target_os = "macos") {
        "macos".to_owned()
    } else if cfg!(target_os = "windows") {
        "windows".to_owned()
    } else {
        "other".to_owned()
    }
}

/// `socket.gethostname()`.
pub fn default_device_model() -> String {
    sysinfo::System::host_name().unwrap_or_else(|_| "localhost".to_owned())
}

/// Behavior of one simulated Bento instance (each process reads its own environment).
#[derive(Debug, Clone, PartialEq)]
pub struct FakeTelegramOptions {
    pub manual_login: bool,
    pub two_factor: bool,
    pub session_too_new: bool,
    pub device_model: String,
    pub platform: String,
    pub app_name: String,
    pub auto_approve_seconds: f64,
    pub qr_ttl_seconds: f64,
    pub poll_interval_seconds: f64,
    /// Which fake account this instance signs in to: a user id or a short name (`ana`, `carlos`, `beto`, `dani`).
    /// Empty: the default account (Ana). A phone login with another account's number signs in to that account.
    pub account: String,
}

impl Default for FakeTelegramOptions {
    fn default() -> Self {
        Self {
            manual_login: false,
            two_factor: false,
            session_too_new: false,
            device_model: default_device_model(),
            platform: default_platform(),
            app_name: "Bento".to_owned(),
            auto_approve_seconds: 2.0,
            qr_ttl_seconds: 30.0,
            poll_interval_seconds: 0.2,
            account: String::new(),
        }
    }
}

impl FakeTelegramOptions {
    /// The options an environment asks for; callers apply overrides by mutating the result.
    pub fn from_environ(environ: &HashMap<String, String>) -> Self {
        Self {
            manual_login: flag(environ, MANUAL_LOGIN_ENV),
            two_factor: flag(environ, TWO_FACTOR_ENV),
            session_too_new: flag(environ, SESSION_TOO_NEW_ENV),
            account: environ
                .get(ACCOUNT_ENV)
                .map(|value| value.trim().to_owned())
                .unwrap_or_default(),
            ..Self::default()
        }
    }

    /// `from_environ(os.environ)`.
    pub fn from_process_env() -> Self {
        let environ: HashMap<String, String> = std::env::vars().collect();
        Self::from_environ(&environ)
    }
}

fn flag(environ: &HashMap<String, String>, name: &str) -> bool {
    environ
        .get(name)
        .map(|value| matches!(value.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_read_the_account_and_flags_from_the_environment() {
        let mut environ = HashMap::new();
        environ.insert(ACCOUNT_ENV.to_owned(), "  carlos ".to_owned());
        environ.insert(TWO_FACTOR_ENV.to_owned(), "Yes".to_owned());
        environ.insert(MANUAL_LOGIN_ENV.to_owned(), "0".to_owned());
        let options = FakeTelegramOptions::from_environ(&environ);
        assert_eq!(options.account, "carlos");
        assert!(options.two_factor);
        assert!(!options.manual_login);
        assert!(!options.session_too_new);
        assert_eq!(FakeTelegramOptions::from_environ(&HashMap::new()).account, "");
    }
}
