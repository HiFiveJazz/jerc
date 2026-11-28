//! Opt-in, content-free timing for intermittent mail-worker stalls.
//!
//! Set JERC_PERF_LOG to a file path. Never log addresses, passwords,
//! mailbox names, Message-IDs, or mail bodies from this module.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Option<Mutex<File>>> = OnceLock::new();
static RUN_ID: OnceLock<String> = OnceLock::new();

fn run_id() -> &'static str {
    RUN_ID.get_or_init(|| {
        format!(
            "{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        )
    })
}

fn output() -> Option<&'static Mutex<File>> {
    LOG.get_or_init(|| {
        let path = std::env::var_os("JERC_PERF_LOG")?;
        if path.is_empty() {
            return None;
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path).ok().map(Mutex::new)
    })
    .as_ref()
}

/// The stage argument must be a fixed, non-user-derived label.
pub(crate) fn record(stage: &'static str, queued: Option<Duration>, elapsed: Duration, ok: bool) {
    let Some(output) = output() else {
        return;
    };
    write_record(output, stage, None, queued, elapsed, ok);
}

/// Correlate UI enqueue/commit and worker execution without logging mailbox
/// names, subjects, message IDs, or other private data.
pub(crate) fn record_request(
    stage: &'static str,
    request_id: u64,
    queued: Option<Duration>,
    elapsed: Duration,
    ok: bool,
) {
    let Some(output) = output() else {
        return;
    };
    write_record(output, stage, Some(request_id), queued, elapsed, ok);
}

// Format outside the mutex and issue one write for the complete line. A
// per-call buffer avoids retaining a logging allocation on every worker.
fn write_record(
    output: &Mutex<File>,
    stage: &'static str,
    request_id: Option<u64>,
    queued: Option<Duration>,
    elapsed: Duration,
    ok: bool,
) {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let current = std::thread::current();
    let worker = current.name().unwrap_or("main");
    let mut line = Vec::with_capacity(256);
    let _ = write!(
        line,
        "ts_ms={ts_ms} run_id={} worker={worker} stage={stage}",
        run_id()
    );
    if let Some(id) = request_id {
        let _ = write!(line, " request_id={id}");
    }
    line.extend_from_slice(b" queue_ms=");
    if let Some(duration) = queued {
        let _ = write!(line, "{:.3}", duration.as_secs_f64() * 1000.0);
    } else {
        line.push(b'-');
    }
    let _ = writeln!(
        line,
        " duration_ms={:.3} ok={ok}",
        elapsed.as_secs_f64() * 1000.0
    );
    if let Ok(mut file) = output.lock() {
        let _ = file.write_all(&line);
    }
}
