//! Port of `bento/adapters/media/`: thumbnails and previews (`generator`), upload metadata (`metadata`, `xmp`,
//! `video_tags`), the decoder allowlist (`image_formats`), ThumbHash placeholders and the blob catalogs.
//!
//! Python resolves these exports lazily so the standalone `bento-ocr` bundle can import `image_formats` without
//! SQLAlchemy; Rust has no import cost, so they are plain re-exports.

pub mod catalog;
pub mod generator;
pub mod image_formats;
pub mod metadata;
pub mod pdfium_library;
pub mod thumbhash;
pub mod video_tags;
pub mod xmp;

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bento_domain::errors::DomainError;

pub use catalog::{BlobSourceMaterializer, LocalBlobPathResolver, SQLiteBlobRefCatalog, SQLiteThumbnailCatalog};
pub use generator::LocalMediaGenerator;
pub use metadata::LocalUploadMetadataExtractor;
pub use video_tags::{FfprobeVideoTagReader, VideoTagReaderPort, VideoTags};

/// Error code of failures Python raised as a bare `RuntimeError` (missing tool, tool failure, timeout, decoder
/// failure). The job fails like any other tool failure; the message never carries file contents.
pub const RUNTIME_ERROR: &str = "runtime_error";

/// `DomainError` standing in for Python's `RuntimeError(message)`.
pub(crate) fn runtime_error(message: impl Into<String>) -> DomainError {
    DomainError {
        code: RUNTIME_ERROR.to_string(),
        message: message.into(),
        details: serde_json::Map::new(),
    }
}

/// Absolute path of an external tool (ffmpeg, ffprobe) from an absolute `PATH` entry, or `None`.
pub(crate) fn tool_path(name: &str) -> Option<PathBuf> {
    crate::child_processes::resolve_executable(name, None, None).map(PathBuf::from)
}

/// Gives `command` the allowlisted child environment (no per-launch secrets) and no stdin.
pub(crate) fn harden_command(command: &mut Command) {
    command.env_clear();
    command.envs(crate::child_processes::child_environment(None, None));
    command.stdin(Stdio::null());
}

/// Result of a finished child process (`subprocess.CompletedProcess` with `text=True`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompletedProcess {
    /// Exit code; `-signal` when a signal ended the process (Python's convention).
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `command` capturing stdout/stderr; `Ok(None)` when it outlived `timeout` (the child is then killed).
pub(crate) fn run_with_timeout(mut command: Command, timeout: Duration) -> io::Result<Option<CompletedProcess>> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    // Own process group, so a timeout also kills grandchildren (e.g. `sh -c` that forks): they would otherwise keep
    // the output pipes open and the readers below would wait for them.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || read_all(stdout));
    let stderr_reader = std::thread::spawn(move || read_all(stderr));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            #[cfg(unix)]
            let _ = Command::new("kill")
                .args(["-KILL", "--", &format!("-{}", child.id())])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(status.map(|status| CompletedProcess {
        returncode: exit_code(&status),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }))
}

fn read_all<R: Read>(source: Option<R>) -> Vec<u8> {
    let mut buffer = Vec::new();
    if let Some(mut source) = source {
        let _ = source.read_to_end(&mut buffer);
    }
    buffer
}

fn exit_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return -signal;
        }
    }
    -1
}

/// Python's `f"{value:g}"` for the timeouts in error messages (`300.0` -> `300`, `0.5` -> `0.5`).
pub(crate) fn format_g(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// Reads up to `limit` bytes, looping over short reads like Python's buffered `read(n)`.
pub(crate) fn read_up_to<R: Read>(reader: &mut R, limit: usize) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::with_capacity(limit.min(1 << 20));
    reader.take(limit as u64).read_to_end(&mut buffer)?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_g_matches_python() {
        assert_eq!(format_g(300.0), "300");
        assert_eq!(format_g(0.5), "0.5");
        assert_eq!(format_g(15.0), "15");
    }

    #[cfg(unix)]
    #[test]
    fn run_with_timeout_kills_a_hanging_child() {
        let started = Instant::now();
        let mut command = Command::new("sh");
        // `; true` keeps every shell from exec'ing `sleep`, so a grandchild holds the pipes (dash always forks).
        command.args(["-c", "sleep 30; true"]);
        let result = run_with_timeout(command, Duration::from_millis(300)).expect("spawn");
        assert!(result.is_none());
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[cfg(unix)]
    #[test]
    fn run_with_timeout_captures_output_and_code() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo out; echo err 1>&2; exit 3"]);
        let result = run_with_timeout(command, Duration::from_secs(10))
            .expect("spawn")
            .expect("finished");
        assert_eq!(result.returncode, 3);
        assert_eq!(result.stdout.trim(), "out");
        assert_eq!(result.stderr.trim(), "err");
    }
}
