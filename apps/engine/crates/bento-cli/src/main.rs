//! Console entry point `bento`. `_sidecar` (hidden) runs the API/worker/migrations inside the same executable.

use std::time::Duration;

/// Synchronous on purpose: `_sidecar` adopts per-launch secrets before any thread exists, and the CLI builds its
/// own runtime afterwards.
pub fn main(argv: Vec<String>) -> i32 {
    if argv.first().map(String::as_str) == Some("_sidecar") {
        return crate::desktop::launcher::main(argv[1..].to_vec());
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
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
