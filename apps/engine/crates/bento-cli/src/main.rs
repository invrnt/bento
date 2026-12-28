//! Console entry point `bento`. `_sidecar` (hidden) runs the API/worker/migrations inside the same executable.

use std::time::Duration;

/// Synchronous on purpose: `_sidecar` adopts per-launch secrets before any thread exists, and the CLI builds its
/// own runtime afterwards.
pub fn main(argv: Vec<String>) -> i32 {
    if argv.first().map(String::as_str) == Some("_sidecar") {
        return crate::desktop::launcher::main(argv[1..].to_vec());
    }
    // Before any thread exists: a device-key passphrase must not stay where child processes inherit it.
    bento_adapters::process_secrets::adopt_environment_secrets(
        [bento_adapters::security::key_passphrase::KEY_PASSPHRASE_ENV],
        None,
    );
    let runtime = match crate::desktop::launcher::build_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("bento: could not start the async runtime: {error}");
            return 1;
        }
    };
    let code = runtime.block_on(crate::app::run(argv, crate::app::RunOptions::default()));
    runtime.shutdown_timeout(Duration::from_secs(2));
    code
}
