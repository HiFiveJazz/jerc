//! Private foreground launcher and bounded, in-process mail drain.
//!
//! Re-exec before starting any workers; never fork a multithreaded TLS process.
//! The child owns the terminal and all workers for the entire session.
use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

const SOCKET_ENV: &str = "JERC_INTERNAL_LAUNCH_SOCKET";
const PARENT_ENV: &str = "JERC_INTERNAL_LAUNCH_PID";
const RELEASE: u8 = b'D';
const SESSION_WAIT: Duration = Duration::from_secs(5);
const REOPEN_REQUEST: &str = "mail-session-reopen";

#[derive(Debug)]
pub struct Session {
    control: UnixStream,
    // Hold until after App (and its cache writer threads) has been dropped.
    _lease: File,
}

/// Only called for an interactive persistent-mail session, before any worker
/// or terminal input thread exists. No public CLI option is required.
pub fn launch_or_join() -> Result<Option<Session>> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Ok(None);
    }
    if let (Some(path), Ok(parent)) = (
        std::env::var_os(SOCKET_ENV),
        std::env::var(PARENT_ENV),
    ) && rustix::process::getppid()
        .is_some_and(|pid| pid.as_raw_pid().to_string() == parent)
    {
        let control = UnixStream::connect(path).context("connecting Jerc launcher")?;
        let lease = acquire_lease()?;
        return Ok(Some(Session { control, _lease: lease }));
    }

    // A private directory is also a capability: other users cannot connect.
    let Ok(directory) = tempfile::Builder::new().prefix("jerc-launch-").tempdir() else {
        return Ok(None);
    };
    let path = directory.path().join("session");
    let Ok(listener) = UnixListener::bind(&path) else {
        return Ok(None);
    };
    listener.set_nonblocking(true)?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env(SOCKET_ENV, &path)
        .env(PARENT_ENV, std::process::id().to_string())
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .context("starting Jerc session")?;
    // Only poll during process startup, not throughout the interactive session.
    let mut control = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
        if let Some(status) = child.try_wait()? {
            drop(directory);
            std::process::exit(status.code().unwrap_or(1));
        }
        thread::sleep(Duration::from_millis(20));
    };
    control.set_nonblocking(false)?;
    let mut byte = [0];
    let released = control.read_exact(&mut byte).is_ok() && byte[0] == RELEASE;
    drop(directory);
    // Dropping Child does not terminate the detached process.
    if released {
        std::process::exit(0);
    }
    std::process::exit(child.wait()?.code().unwrap_or(1));
}

/// Use a stable private lock, not a PID file: crash/kill automatically releases
/// it. The lock spans all configured accounts because outbox and undo files
/// can be shared even across different configuration files.
fn acquire_lease() -> Result<File> {
    let root = dirs::data_local_dir()
        .context("cannot locate Jerc local data directory")?
        .join("jerc");
    acquire_lease_at(&root, SESSION_WAIT)
}

fn acquire_lease_at(root: &std::path::Path, wait: Duration) -> Result<File> {
    fs::create_dir_all(root)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(root.join("mail-session.lock"))?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => {
                let _ = fs::remove_file(root.join(REOPEN_REQUEST));
                return Ok(file);
            }
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                // Ask a draining session to yield once its submitted writes
                // have finished. The journal lock is still the authority.
                if !recent_reopen_request(root) {
                    let _ = OpenOptions::new().create(true).truncate(true).write(true)
                        .mode(0o600).open(root.join(REOPEN_REQUEST));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(fs::TryLockError::WouldBlock) => {
                anyhow::bail!("Another Jerc session is active or finishing mail changes. Try again shortly.");
            }
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn recent_reopen_request(root: &std::path::Path) -> bool {
    fs::metadata(root.join(REOPEN_REQUEST))
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age <= SESSION_WAIT)
}

pub(crate) fn reopen_requested() -> bool {
    dirs::data_local_dir()
        .is_some_and(|root| recent_reopen_request(&root.join("jerc")))
}

impl Session {
    /// Terminal restoration and input-thread shutdown MUST precede this call.
    /// Only release the launcher after leaving the shell's session and
    /// redirecting standard descriptors; background output cannot corrupt it.
    pub(crate) fn detach(&mut self) -> Result<()> {
        let null = File::options().read(true).write(true).open("/dev/null")?;
        rustix::process::setsid().context("detaching Jerc mail session")?;
        rustix::stdio::dup2_stdin(&null)?;
        rustix::stdio::dup2_stdout(&null)?;
        rustix::stdio::dup2_stderr(&null)?;
        self.control.write_all(&[RELEASE])?;
        Ok(())
    }
}

fn interrupted_notice_path() -> Option<std::path::PathBuf> {
    Some(dirs::data_local_dir()?.join("jerc").join("background-interrupted"))
}

/// Do not silently present an unacknowledged non-journaled write as complete.
/// No message content, identifiers, credentials or server errors are stored.
pub(crate) fn record_interrupted_drain() {
    if let Some(path) = interrupted_notice_path() {
        let _ = OpenOptions::new().create(true).truncate(true).write(true)
            .mode(0o600).open(path).and_then(|file| file.sync_all());
    }
}

pub(crate) fn take_interrupted_drain_notice() -> bool {
    interrupted_notice_path().is_some_and(|path| fs::remove_file(path).is_ok())
}

#[cfg(test)]
#[path = "background_tests.rs"]
mod tests;
