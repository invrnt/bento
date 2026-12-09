//! Every sidecar command moves desktop secrets out of the environment, and CLI and headless API tokens are
//! adopted out of the environment:
//! every sidecar command adopts the per-launch secrets into the process-private holder
//! and removes them from the environment that child processes would inherit.
//!
//! It runs the launcher in this process and changes the process environment, so this binary has a single test.

use bento_adapters::process_secrets;

const SECRETS: [(&str, &str); 4] = [
    ("BENTO_DESKTOP_API_TOKEN", "per-launch-token-with-more-than-32-chars"),
    ("BENTO_DEVICE_WRAPPING_KEY", "AAAA"),
    ("BENTO_DESKTOP_CLI_TOKEN", "cccccccccccccccccccccccccccccccccccccccc"),
    ("BENTO_API_TOKEN", "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh"),
];

/// Sound here: the only test of this binary, run before the launcher starts any thread.
#[allow(unsafe_code)]
fn set_environment(data_dir: &std::path::Path) {
    unsafe {
        std::env::set_var("DATA_DIR", data_dir);
        for (name, value) in SECRETS {
            std::env::set_var(name, value);
        }
    }
}

#[test]
fn every_sidecar_command_moves_the_secrets_out_of_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    process_secrets::clear();
    set_environment(dir.path());

    assert_eq!(
        bento_cli::desktop::launcher::main(vec!["probe".into(), "runtime".into()]),
        0
    );

    for (name, value) in SECRETS {
        assert!(std::env::var_os(name).is_none(), "{name} stayed in the environment");
        assert_eq!(process_secrets::get(name).as_deref(), Some(value), "{name}");
    }
    process_secrets::clear();
}
