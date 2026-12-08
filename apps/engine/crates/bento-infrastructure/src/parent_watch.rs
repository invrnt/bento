//! Port of `bento/infrastructure/parent_watch.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Stop a sidecar once the desktop host that launched it is gone.
//!
//! Electron passes its own PID in `BENTO_PARENT_PID`. Watching that PID (not the parent PID) also works when
//! a wrapper sits between the host and this process. When the host disappears, the sidecar asks itself to stop
//! through its normal shutdown path and, if that does not finish within the grace period, exits hard so no
//! orphan keeps the data directory open.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

pub const PARENT_PID_ENV: &str = "BENTO_PARENT_PID";
pub const POLL_INTERVAL_SECONDS: f64 = 1.0;
pub const GRACE_SECONDS: f64 = 5.0;

/// Returns true while the parent process is alive.
pub type ParentProbe = Box<dyn FnMut() -> bool + Send>;

/// How the process asks itself to stop. The composition root installs one that triggers the tokio shutdown
/// (the same path as SIGTERM/Ctrl-C); without it a SIGTERM is sent to this process on POSIX.
pub type GracefulStopHook = Arc<dyn Fn() + Send + Sync>;

static GRACEFUL_STOP_HOOK: Lazy<Mutex<Option<GracefulStopHook>>> = Lazy::new(|| Mutex::new(None));

pub fn set_graceful_stop_hook(hook: Option<GracefulStopHook>) {
    *GRACEFUL_STOP_HOOK.lock() = hook;
}

pub fn parent_pid_from(environ: &HashMap<String, String>) -> Option<u32> {
    let raw = environ.get(PARENT_PID_ENV).map(|value| value.trim()).unwrap_or("");
    if raw.is_empty() || !raw.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let pid: u32 = raw.parse().ok()?;
    if pid > 1 && pid != std::process::id() {
        Some(pid)
    } else {
        None
    }
}

/// Bind to the parent now, so a later PID reuse cannot pass for the original parent: the probe remembers the
/// process start time and treats a different process under the same PID (or a zombie) as gone.
pub fn open_parent_probe(pid: u32) -> ParentProbe {
    let target = Pid::from_u32(pid);
    let Ok(mut system) = System::new() else {
        // Process information is unavailable on this platform: fall back to "always alive" (watch disabled).
        return Box::new(|| true);
    };
    let refresh = move |system: &mut System| {
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[target]), true, ProcessRefreshKind::nothing());
    };
    refresh(&mut system);
    let Some(started) = system.process(target).map(|process| process.start_time()) else {
        return Box::new(|| false);
    };
    Box::new(move || {
        refresh(&mut system);
        match system.process(target) {
            Some(process) => process.start_time() == started && process.status() != ProcessStatus::Zombie,
            None => false,
        }
    })
}

pub fn stop_after_parent_exit() {
    detach_stdio();
    request_graceful_stop();
}

/// The host read our stdout/stderr pipes; with it gone, writes to them fail during shutdown and stall it, so
/// send both to the null device.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn detach_stdio() {
    use std::os::fd::AsRawFd;

    unsafe extern "C" {
        fn dup2(oldfd: i32, newfd: i32) -> i32;
    }

    let Ok(null) = std::fs::OpenOptions::new().write(true).open("/dev/null") else {
        return;
    };
    for target in [std::io::stdout().as_raw_fd(), std::io::stderr().as_raw_fd()] {
        // SAFETY: `dup2` only replaces the descriptor table entry `target` (stdout/stderr, owned by the process
        // for its whole life) with a duplicate of the open `null` file; no Rust object owns those numbers
        // exclusively, and a failure (-1) leaves them untouched.
        let _ = unsafe { dup2(null.as_raw_fd(), target) };
    }
}

/// Windows: the console handles stay as they are (no safe equivalent without extra crates); the hard exit
/// after the grace period still guarantees no orphan.
#[cfg(not(unix))]
pub fn detach_stdio() {}

pub fn request_graceful_stop() {
    let hook = GRACEFUL_STOP_HOOK.lock().clone();
    if let Some(hook) = hook {
        hook();
        return;
    }
    // API and worker both stop cleanly on SIGTERM on POSIX.
    let pid = Pid::from_u32(std::process::id());
    if let Ok(mut system) = System::new() {
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), false, ProcessRefreshKind::nothing());
        if let Some(process) = system.process(pid) {
            let _ = process.kill_with(sysinfo::Signal::Term);
        }
    }
}

fn hard_exit() {
    std::process::exit(1);
}

/// Keyword arguments of `watch_parent` (injectable for tests).
pub struct WatchParentOptions {
    pub on_parent_exit: Box<dyn FnMut() + Send>,
    pub hard_exit: Box<dyn FnMut() + Send>,
    pub interval: f64,
    pub grace: f64,
    pub sleep: Box<dyn FnMut(f64) + Send>,
}

impl Default for WatchParentOptions {
    fn default() -> Self {
        Self {
            on_parent_exit: Box::new(stop_after_parent_exit),
            hard_exit: Box::new(hard_exit),
            interval: POLL_INTERVAL_SECONDS,
            grace: GRACE_SECONDS,
            sleep: Box::new(|seconds| std::thread::sleep(Duration::from_secs_f64(seconds.max(0.0)))),
        }
    }
}

/// Blocks until the parent is gone, then stops this process.
pub fn watch_parent(mut probe: ParentProbe, mut options: WatchParentOptions) {
    while probe() {
        (options.sleep)(options.interval);
    }
    (options.on_parent_exit)();
    (options.sleep)(options.grace);
    (options.hard_exit)();
}

pub fn start_parent_watch(environ: &HashMap<String, String>) -> Option<JoinHandle<()>> {
    let pid = parent_pid_from(environ)?;
    let probe = open_parent_probe(pid);
    std::thread::Builder::new()
        .name("bento-parent-watch".to_string())
        .spawn(move || watch_parent(probe, WatchParentOptions::default()))
        .ok()
}

/// `start_parent_watch(os.environ)`.
pub fn start_parent_watch_from_env() -> Option<JoinHandle<()>> {
    let environ: HashMap<String, String> = std::env::vars().collect();
    start_parent_watch(&environ)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(value: Option<&str>) -> HashMap<String, String> {
        value
            .map(|value| HashMap::from([(PARENT_PID_ENV.to_string(), value.to_string())]))
            .unwrap_or_default()
    }

    #[test]
    fn parent_pid_comes_only_from_a_valid_foreign_pid() {
        assert_eq!(parent_pid_from(&env(None)), None);
        assert_eq!(parent_pid_from(&env(Some("abc"))), None);
        assert_eq!(parent_pid_from(&env(Some("1"))), None);
        assert_eq!(parent_pid_from(&env(Some(&std::process::id().to_string()))), None);
        assert_eq!(parent_pid_from(&env(Some(" 4242 "))), Some(4242));
    }

    #[test]
    fn watch_requests_graceful_stop_then_hard_exit_once_parent_is_gone() {
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut alive = vec![true, true, false].into_iter();
        let record = |events: &Arc<Mutex<Vec<String>>>, text: &'static str| {
            let events = Arc::clone(events);
            Box::new(move || events.lock().push(text.to_string())) as Box<dyn FnMut() + Send>
        };
        let sleeps = Arc::clone(&events);
        watch_parent(
            Box::new(move || alive.next().unwrap_or(false)),
            WatchParentOptions {
                on_parent_exit: record(&events, "graceful"),
                hard_exit: record(&events, "hard"),
                interval: 0.5,
                grace: 5.0,
                sleep: Box::new(move |seconds| sleeps.lock().push(format!("sleep {seconds:.1}"))),
            },
        );
        assert_eq!(
            *events.lock(),
            vec!["sleep 0.5", "sleep 0.5", "graceful", "sleep 5.0", "hard"]
        );
    }

    #[test]
    fn start_without_parent_pid_does_nothing() {
        assert!(start_parent_watch(&HashMap::new()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn probe_tracks_a_real_process() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let mut probe = open_parent_probe(child.id());
        assert!(probe());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!probe());
    }
}
