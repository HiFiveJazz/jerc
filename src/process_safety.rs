//! Bounded subprocess I/O for secrets and cryptographic material.
//! Never inherit the terminal or include child stderr in user-facing errors.
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn collect(pipe: impl Read + Send + 'static, limit: usize) -> mpsc::Receiver<Result<Vec<u8>>> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let result = (|| {
            let mut bytes = Vec::new();
            pipe.take(limit as u64 + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= limit, "helper output exceeds its limit");
            Ok(bytes)
        })();
        let _ = tx.send(result);
    });
    rx
}

fn stop(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
        // The helper is in its own process group; don't leave a shell child
        // running when the configured timeout expires.
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) fn run(
    command: &mut Command,
    input: Option<&[u8]>,
    stdout_limit: usize,
    stderr_limit: usize,
    timeout: Duration,
) -> Result<Output> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(if stderr_limit > 0 {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().context("starting local helper")?;
    let started = Instant::now();
    let stdout = collect(child.stdout.take().expect("piped stdout"), stdout_limit);
    let stderr = child.stderr.take().map(|pipe| collect(pipe, stderr_limit));
    let writer = input.map(|bytes| {
        let bytes = bytes.to_vec();
        let mut stdin = child.stdin.take().expect("piped stdin");
        let (tx, rx) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let _ = tx.send(stdin.write_all(&bytes));
        });
        rx
    });
    let remaining = || timeout.saturating_sub(started.elapsed());
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if !remaining().is_zero() => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                stop(&mut child);
                bail!("local helper timed out");
            }
            Err(error) => {
                stop(&mut child);
                return Err(error).context("waiting for local helper");
            }
        }
    };
    // A child can exit while a descendant still holds a pipe. Don't block
    // forever waiting for EOF. Detached readers retain at most their limits.
    let stdout = stdout
        .recv_timeout(remaining())
        .context("reading helper output")??;
    let stderr = match stderr {
        Some(rx) => rx
            .recv_timeout(remaining())
            .context("reading helper status")??,
        None => Vec::new(),
    };
    if let Some(rx) = writer {
        rx.recv_timeout(remaining())
            .context("writing helper input")??;
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(all(test, unix))]
mod tests;
