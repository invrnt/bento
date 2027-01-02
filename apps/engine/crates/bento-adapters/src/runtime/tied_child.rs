//! Child processes that must not outlive the engine, even when it aborts (`panic = "abort"`, SIGKILL, a crash).
//! `kill_on_drop` only runs on a clean drop, so on its own an aborted engine leaves the child running.
//!
//! - Linux and Android: the child asks the kernel for SIGKILL when its parent dies (`PR_SET_PDEATHSIG`). The kernel
//!   ties that signal to the thread that forked, not to the process, so every spawn goes through one thread that
//!   lives as long as the process: a short-lived thread (tokio's blocking pool, `block_in_place`) would otherwise kill
//!   a healthy child when it exits.
//! - Windows: the child joins a job object that kills its processes when its last handle closes, which happens when
//!   the engine exits for any reason.
//! - macOS has neither: callers also record the child (see `LlamaServerProcess::reap_orphans`) and stop it on the
//!   next start.

use std::io;

use tokio::process::{Child, Command};

/// Spawns `command` so the child dies with this process (where the platform allows it).
pub(crate) async fn spawn_tied(command: Command) -> io::Result<Child> {
    imp::spawn_tied(command).await
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use std::io;
    use std::sync::OnceLock;
    use std::sync::mpsc;

    use tokio::process::{Child, Command};
    use tokio::runtime::Handle;
    use tokio::sync::oneshot;

    type Job = (Handle, Command, oneshot::Sender<io::Result<Child>>);

    /// The thread that forks every tied child; it never exits, so the death signal fires only with the process.
    fn spawner() -> &'static mpsc::Sender<Job> {
        static SPAWNER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
        SPAWNER.get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("bento-child-spawner".to_string())
                .spawn(move || {
                    for (handle, mut command, reply) in receiver {
                        // The child belongs to the caller's runtime (its reaper), not to this thread.
                        let _entered = handle.enter();
                        let _ = reply.send(command.spawn());
                    }
                })
                .expect("spawn the child spawner thread");
            sender
        })
    }

    pub(super) async fn spawn_tied(mut command: Command) -> io::Result<Child> {
        let parent = i32::try_from(std::process::id()).unwrap_or(0);
        #[allow(unsafe_code)]
        // SAFETY: the hook runs in the forked child before exec and only makes async-signal-safe calls.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                // The engine died between fork and prctl: the signal was never armed, so leave now.
                if libc::getppid() != parent {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
        let (reply, answer) = oneshot::channel();
        spawner()
            .send((Handle::current(), command, reply))
            .map_err(|_| io::Error::other("the child spawner thread is gone"))?;
        answer
            .await
            .map_err(|_| io::Error::other("the child spawner thread dropped the request"))?
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::sync::OnceLock;

    use tokio::process::{Child, Command};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    /// One kill-on-close job for the whole process. Its handle is never closed: Windows closes it when the engine
    /// exits, and that kills every child in it. `None` when the job could not be made.
    fn job() -> Option<usize> {
        static JOB: OnceLock<Option<usize>> = OnceLock::new();
        *JOB.get_or_init(|| {
            #[allow(unsafe_code)]
            // SAFETY: plain Win32 calls on a handle this function owns; the limit struct is zeroed then filled.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).ok()?;
                let set =
                    SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size);
                if set == 0 {
                    return None;
                }
                Some(job as usize)
            }
        })
    }

    pub(super) async fn spawn_tied(mut command: Command) -> io::Result<Child> {
        let child = command.spawn()?;
        match (job(), child.raw_handle()) {
            (Some(job), Some(process)) => {
                #[allow(unsafe_code)]
                // SAFETY: both handles are open: the job lives for the process, the child is not reaped yet.
                let assigned = unsafe { AssignProcessToJobObject(job as HANDLE, process as HANDLE) };
                if assigned == 0 {
                    tracing::warn!(
                        target: "bento.runtime",
                        "Could not tie a child process to the engine ({})",
                        io::Error::last_os_error()
                    );
                }
            }
            _ => tracing::warn!(target: "bento.runtime", "No job object: a child process may outlive the engine"),
        }
        Ok(child)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
mod imp {
    use std::io;

    use tokio::process::{Child, Command};

    pub(super) async fn spawn_tied(mut command: Command) -> io::Result<Child> {
        command.spawn()
    }
}
