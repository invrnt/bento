//! Android runtime seams: installed settings, platform defaults, the device's platform and name.

use std::collections::HashMap;

use bento_domain::devices::DevicePlatform;
use bento_domain::settings::PersistedSettings;
use bento_domain::settings_registry::{PLATFORM_DEFAULTS, platform_default};
use bento_http::routes_pairing::local_device_info;
use bento_infrastructure::mtproto::wiring::device_description;
use bento_infrastructure::settings::{Settings, get_settings, install_settings, load_effective_settings_with};
use serde_json::Value;

fn same(left: &Value, right: &Value) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => left == right,
    }
}

fn base(data_dir: &std::path::Path) -> Settings {
    Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        ..Settings::default()
    }
}

#[test]
fn installed_settings_bypass_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let explicit = Settings {
        data_dir: dir.path().join("phone").to_string_lossy().into_owned(),
        storage_backend: "fake".to_owned(),
        ..Settings::default()
    };
    install_settings(Some(explicit.clone()));
    let installed = get_settings().unwrap();
    install_settings(None);
    assert!(*installed == explicit);
}

#[test]
fn platform_defaults_apply_only_on_android_and_saved_values_win() {
    let dir = tempfile::tempdir().unwrap();
    let process_env = HashMap::new();
    let android_env = HashMap::from([("BENTO_PLATFORM".to_owned(), "android".to_owned())]);
    let none = || Some(PersistedSettings::default());
    let android =
        load_effective_settings_with(Some(base(dir.path())), Some(&android_env), none(), &process_env).unwrap();
    let desktop =
        load_effective_settings_with(Some(base(dir.path())), Some(&HashMap::new()), none(), &process_env).unwrap();
    assert_eq!(android.platform, "android");
    let android_values = serde_json::to_value(&android).unwrap();
    let desktop_values = serde_json::to_value(&desktop).unwrap();
    for (key, value) in &PLATFORM_DEFAULTS["android"] {
        assert!(same(&android_values[*key], value), "{key}: {}", android_values[*key]);
        assert!(
            same(platform_default(key, "auto"), &desktop_values[*key]),
            "{key}: {}",
            desktop_values[*key]
        );
    }
    assert_eq!(
        (
            desktop.backup_wifi_only,
            desktop.ocr_requires_charging,
            desktop.backup_only_charging
        ),
        (false, false, false)
    );

    let saved = PersistedSettings {
        values: HashMap::from([("backup_wifi_only".to_owned(), "false".to_owned())]),
        ..PersistedSettings::default()
    };
    let overridden =
        load_effective_settings_with(Some(base(dir.path())), Some(&android_env), Some(saved), &process_env).unwrap();
    assert!(!overridden.backup_wifi_only);
}

#[test]
fn android_device_platform_and_name() {
    let settings = Settings {
        data_dir: "/tmp/x".to_owned(),
        platform: "android".to_owned(),
        device_name: "Pixel 7a".to_owned(),
        ..Settings::default()
    };
    let description = device_description(Some(&settings));
    assert_eq!(
        (description.platform, description.name.as_str()),
        (DevicePlatform::Android, "Pixel 7a")
    );
    let info = local_device_info(&settings);
    assert_eq!(
        (info.platform, info.name.as_str()),
        (DevicePlatform::Android, "Pixel 7a")
    );
    let desktop = Settings {
        data_dir: "/tmp/x".to_owned(),
        ..Settings::default()
    };
    assert_ne!(local_device_info(&desktop).platform, DevicePlatform::Android);
}
