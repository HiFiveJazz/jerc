use std::io::{self, BufWriter, Stdout, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::{Terminal, TerminalOptions, Viewport};
use ratatui_image::picker::Picker;

use crate::app::{App, NewMailNotice};
use crate::backend;
use crate::config::Config;
use crate::outgoing;
use crate::ui;
use crate::worker::{RuntimeEvent, WorkerHandle};

#[cfg(unix)]
pub mod background;

// The event enum is deliberately large; preallocating thousands of slots in
// both the runtime and per-epoch relay channels wastes ~10 MiB on 64-bit Linux.
// A bounded queue still absorbs bursts while the UI renders.
const RUNTIME_EVENT_QUEUE_CAPACITY: usize = 512;
const TERMINAL_OUTPUT_CAPACITY: usize = 64 * 1024;
// Resize events are the normal path; a slow fallback repairs a missed event.
const TERMINAL_SIZE_RECHECK: Duration = Duration::from_secs(2);
type AppTerminal = Terminal<CrosstermBackend<BufWriter<Stdout>>>;

/// CLI-only startup actions. The default remains identical to `run_tui`.
#[derive(Debug, Default)]
pub struct LaunchOptions {
    pub account: Option<String>,
    pub offline: bool,
    pub open_first_message: bool,
    pub compose: Option<StartupCompose>,
    #[cfg(unix)]
    pub background: Option<background::Session>,
}

#[derive(Debug, Default)]
pub struct StartupCompose {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<std::path::PathBuf>,
}

/// Runtime-only toggles, kept together so event-loop arguments stay focused.
struct EventLoopOptions {
    offline: bool,
    open_first_message: bool,
}

pub fn run_tui(config: Config) -> Result<()> {
    run_tui_with_options(config, LaunchOptions::default())
}

pub fn run_tui_with_options(config: Config, options: LaunchOptions) -> Result<()> {
    #[cfg(unix)]
    let mut background_session = options.background;
    #[cfg(unix)]
    let allow_background = background_session.is_some();
    #[cfg(not(unix))]
    let allow_background = false;
    let (config, configuration_warnings) = validate_account_configuration(config)?;
    let (runtime_tx, runtime_rx) = sync_channel::<RuntimeEvent>(RUNTIME_EVENT_QUEUE_CAPACITY);
    let active_epoch = Arc::new(AtomicU64::new(0));
    let worker_tx = scoped_worker_sender(runtime_tx.clone(), Arc::clone(&active_epoch), 0);
    let account_index = options
        .account
        .as_deref()
        .map(|name| {
            config
                .accounts
                .iter()
                .position(|account| account.name == name)
                .ok_or_else(|| anyhow!("no configured account named {name:?}"))
        })
        .transpose()?;
    let workers = create_workers(&config, worker_tx, options.offline)?;
    let mut app = App::new(&config, workers);
    app.background_quit_allowed = allow_background && !options.offline;
    // Optional user assets; failure to create the directory must not prevent mail.
    let _ = std::fs::create_dir_all(sound_directory(&app.setup_config_path));
    if let Some(index) = account_index {
        app.account_index = index;
    }
    if options.offline {
        app.bootstrap_local_only(&config);
    } else {
        app.bootstrap();
    }
    if let Some(compose) = options.compose {
        app.open_cli_compose(compose);
    }
    if options.offline {
        app.status = crate::app::StatusLine::context("offline mode — cached mail only");
    }
    app.attach_setup_sender(runtime_tx.clone());
    app.startup_warnings.extend(configuration_warnings);
    #[cfg(unix)]
    if background_session.is_some() && background::take_interrupted_drain_notice() {
        app.startup_warnings.push(
            "Previous background mail changes did not finish. Check affected folders and Outbox before retrying.".into(),
        );
    }
    if !app.startup_warnings.is_empty() {
        app.status = crate::app::StatusLine::error(format!(
            "{} account configuration issue(s) — press ! for details",
            app.startup_warnings.len()
        ));
    }

    let _terminal_guard = TerminalGuard::enter()?;
    let stdout = BufWriter::with_capacity(TERMINAL_OUTPUT_CAPACITY, io::stdout());
    let backend = CrosstermBackend::new(stdout);
    let (width, height) = crossterm::terminal::size()?;
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, width, height)),
        },
    )?;
    terminal.clear()?;

    // Paint the application shell immediately. Terminal image capability
    // detection is one of the few startup operations that must synchronously
    // read stdio before our input thread starts, and some terminals take a few
    // hundred milliseconds to answer. First paint should not be held hostage by
    // that query; worker results can queue safely while it completes.
    render(&mut terminal, &mut app)?;

    // ratatui-image must query terminal graphics capabilities after entering
    // the alternate screen but before the input thread starts consuming escape
    // sequence responses. Fall back to portable half-block rendering when the
    // terminal does not answer the protocol query.
    terminal.backend_mut().flush()?;
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    app.configure_mail_images(picker, runtime_tx.clone());
    let input = spawn_input_thread(runtime_tx.clone());

    // The capability probe may have taken long enough for a resize.
    refresh_terminal_size(&mut terminal, &mut app)?;
    // Redraw once with the resolved image protocol before entering the event loop.
    render(&mut terminal, &mut app)?;
    // Quit must not wait for a busy IMAP SELECT/FETCH or for a full worker
    // queue. Keep the normal graceful worker shutdown for account reloads,
    // but detach network workers on final process exit (including UI errors).
    // Keep cleanup/revocation jobs alive through the event loop and join them
    // after the terminal has been restored, even if the loop returns an error.
    let mut oauth_cleanup_jobs: Vec<thread::JoinHandle<()>> = Vec::new();
    let result = event_loop(
        &mut terminal,
        &mut app,
        &runtime_rx,
        runtime_tx,
        Arc::clone(&active_epoch),
        &mut oauth_cleanup_jobs,
        EventLoopOptions {
            offline: options.offline,
            open_first_message: options.open_first_message,
        },
    );
    // Stop the input producer before crossterm restores the TTY. Otherwise a
    // detached process could steal keystrokes from the shell.
    input.stop();
    let flush_result = terminal.backend_mut().flush();
    drop(terminal);
    drop(_terminal_guard);
    #[cfg(unix)]
    if result.is_ok()
        && app.should_quit
        && app.background_quit_allowed
        && app.has_background_mail_work()
        && let Some(session) = background_session.as_mut()
    {
        // If detaching fails, retain the original process and drain anyway.
        // Never discard submitted writes merely because handoff failed.
        let detached = session.detach().is_ok();
        drain_mail_work(&mut app, &runtime_rx, &active_epoch, detached);
    }
    app.retry_completed_journal_checkpoints();
    app.detach_network_workers_for_exit();
    for job in oauth_cleanup_jobs {
        let _ = job.join();
    }
    result.and_then(|()| flush_result.map_err(Into::into))
}

/// Invalid account URIs must not keep correctly configured accounts from
/// opening. In particular, a bad SMTP URL disables only sending on that
/// account; receiving remains available. Never include URL credentials or
/// command values in diagnostics rendered by the TUI.
fn validate_account_configuration(mut config: Config) -> Result<(Config, Vec<String>)> {
    let mut warnings = Vec::new();
    config.accounts.retain_mut(|account| {
        if backend::from_account(account).is_err() {
            if account.source.trim().is_empty() || matches!(account.source.as_str(), "imap" | "imaps" | "imap+starttls") {
                warnings.push(format!(
                    "{}: incoming IMAP shorthand could not be configured. Set email and, \
                     for a custom provider, imap_host; or use a full imaps:// or imap+starttls:// URI. Account skipped.",
                    account.name,
                ));
            } else {
                let scheme = safe_scheme(&account.source);
                warnings.push(format!(
                    "{}: incoming source uses invalid or unsupported scheme '{scheme}'. \
                     Use graph, maildir://, imaps://, imap+starttls://, jmaps://, jmaps+bearer://, pop3s://, or pop3+starttls://. Account skipped.",
                    account.name,
                ));
            }
            return false;
        }
        if outgoing::from_account(account).is_err() {
            if account.outgoing.as_deref().is_some_and(|outgoing| matches!(outgoing, "smtp" | "smtps" | "starttls" | "smtp+none" | "smtps+none" | "smtp+plain" | "smtps+plain" | "smtp+login" | "smtps+login")) {
                warnings.push(format!(
                    "{}: outgoing SMTP shorthand could not be configured. Set email and, \
                     for a custom provider, smtp_host; or use a full smtps:// or smtp:// URI. Receiving works; sending disabled until fixed.",
                    account.name,
                ));
            } else {
                let scheme = account.outgoing.as_deref().map(safe_scheme).unwrap_or("<missing>");
                warnings.push(format!(
                    "{}: outgoing transport '{scheme}' is invalid. Use smtp:// or smtps:// \
                     (optional +login, +plain, +none, +xoauth2 or +oauthbearer), jmap, graph (native accounts only), or an absolute sendmail path. Receiving works; sending disabled until fixed.",
                    account.name,
                ));
            }
            account.outgoing = None;
        }
        true
    });
    if config.accounts.is_empty() && !warnings.is_empty() {
        return Err(anyhow!(
            "no usable incoming accounts; check [[accounts]].source in config.toml ({} account(s) invalid)",
            warnings.len(),
        ));
    }
    Ok((config, warnings))
}

/// Validate account schemes and configuration without making connections.
pub fn check_configuration(config: Config) -> Result<usize> {
    let (checked, warnings) = validate_account_configuration(config)?;
    anyhow::ensure!(warnings.is_empty(), "{}", warnings.join("\n"));
    Ok(checked.accounts.len())
}

fn safe_scheme(uri: &str) -> &str {
    if uri == "graph" { return "graph"; }
    let scheme = uri
        .split_once("://")
        .map_or("<invalid>", |(scheme, _)| scheme);
    // Never display an entire malformed URI: it may include a password.
    if scheme.len() > 32
        || !scheme
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "+-._".contains(ch))
    {
        "<invalid>"
    } else {
        scheme
    }
}

/// Each configuration has an independent worker-output channel. Results that
/// arrive late from a removed account keep their epoch and cannot be mistaken
/// for results from a new account reusing the same numeric index.
fn scoped_worker_sender(
    runtime_tx: SyncSender<RuntimeEvent>,
    active_epoch: Arc<AtomicU64>,
    epoch: u64,
) -> SyncSender<RuntimeEvent> {
    let (sender, receiver) = sync_channel::<RuntimeEvent>(RUNTIME_EVENT_QUEUE_CAPACITY);
    thread::Builder::new()
        .name("mail-event-relay".to_owned())
        .spawn(move || {
            while let Ok(event) = receiver.recv() {
                if active_epoch.load(Ordering::Acquire) != epoch {
                    continue;
                }
                if runtime_tx
                    .send(RuntimeEvent::ScopedWorker {
                        epoch,
                        event: Box::new(event),
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .expect("failed to start account event relay");
    sender
}

/// Worker events are scoped to their account configuration, not only to the
/// worker generation. Leave terminal input, setup, and image events unchanged.
fn unwrap_current_worker_event(event: RuntimeEvent, epoch: u64) -> Option<RuntimeEvent> {
    match event {
        RuntimeEvent::ScopedWorker {
            epoch: source,
            event,
        } if source == epoch => Some(*event),
        RuntimeEvent::ScopedWorker { .. } => None,
        other => Some(other),
    }
}

fn create_worker(
    index: usize,
    account: &crate::config::AccountConfig,
    runtime_tx: &SyncSender<RuntimeEvent>,
    offline: bool,
) -> Result<WorkerHandle> {
    // Deliberately do not construct a network client while offline. Even
    // manual refresh and background recovery then cannot make a connection.
    if offline
        && backend::BackendKind::from_source(&account.source) != Some(backend::BackendKind::Maildir)
    {
        return Ok(WorkerHandle::spawn_with_idle_and_selected(
            index,
            Box::new(OfflineBackend),
            None,
            None,
            None,
            None,
            runtime_tx.clone(),
        ));
    }
    // JMAP workers share a bounded account-scoped metadata cache and HTTP
    // connection pool; a single account-wide watch replaces folder watchers.
    let kind = backend::BackendKind::from_source(&account.source);
    if kind == Some(backend::BackendKind::Jmap) {
        let foreground = backend::JmapBackend::new(
            backend::JmapSource::parse(&account.source)?,
            account.source_cred_cmd.clone(),
            account,
        )?;
        let background = foreground.fork();
        let watch = foreground.fork();
        return Ok(WorkerHandle::spawn_with_idle_and_selected(
            index,
            Box::new(foreground),
            Some(Box::new(background)),
            Some(Box::new(watch)),
            None,
            outgoing::from_account(account)?,
            runtime_tx.clone(),
        ));
    }
    if kind == Some(backend::BackendKind::Graph) {
        let foreground = backend::GraphBackend::new(account)?;
        let background = foreground.fork();
        return Ok(WorkerHandle::spawn_with_idle_and_selected(
            index, Box::new(foreground), Some(Box::new(background)), None, None,
            outgoing::from_account(account)?, runtime_tx.clone(),
        ));
    }
    let backend = backend::from_account(account)?;
    // STATUS and preview preloading share a lazy background session.
    // Maildir uses a separate inexpensive local worker as well, so
    // disk reads cannot stall interactive navigation.
    // POP3 maildrops frequently reject concurrent sessions because the server
    // locks the transaction mailbox. Keep exactly one POP3 connection; status
    // requests share the foreground worker and speculative warming is disabled.
    let status_backend = if kind == Some(backend::BackendKind::Pop3) {
        None
    } else {
        Some(backend::from_account(account)?)
    };
    let idle_backend = if kind == Some(backend::BackendKind::Imap) {
        Some(backend::from_account(account)?)
    } else {
        None
    };
    // An independent selected-folder watch only starts when the user opens
    // a non-Inbox mailbox; all other accounts retain their Inbox watch only.
    let selected_idle_backend = if kind == Some(backend::BackendKind::Imap) {
        Some(backend::from_account(account)?)
    } else {
        None
    };
    let sender = outgoing::from_account(account)?;
    let mut worker = WorkerHandle::spawn_with_idle_and_selected(
        index,
        backend,
        status_backend,
        idle_backend,
        selected_idle_backend,
        sender,
        runtime_tx.clone(),
    );
    if kind == Some(backend::BackendKind::Imap) {
        worker.enable_foreground_recovery(index, account.clone(), runtime_tx.clone());
    }
    Ok(worker)
}

/// Network-free backend used by `--offline`. Restored disk caches remain
/// available in the application, while all uncached operations fail locally.
struct OfflineBackend;

impl backend::MailBackend for OfflineBackend {
    fn capabilities(&self) -> crate::model::Capabilities {
        crate::model::Capabilities::MAILDIR
    }
    fn connect(&mut self) -> Result<()> {
        Err(anyhow!("offline mode: network access disabled"))
    }
    fn list_mailboxes(&mut self) -> Result<Vec<crate::model::Mailbox>> {
        Err(anyhow!("offline mode"))
    }
    fn mailbox_status(&mut self, _name: &str) -> Result<(usize, usize)> {
        Err(anyhow!("offline mode"))
    }
    fn open_mailbox(
        &mut self,
        _name: &str,
        _offset: usize,
        _limit: usize,
    ) -> Result<crate::model::MessagePage> {
        Err(anyhow!("offline mode"))
    }
    fn fetch_body(
        &mut self,
        _mailbox: &str,
        _id: &crate::model::MessageId,
    ) -> Result<crate::model::MessageBody> {
        Err(anyhow!("offline mode"))
    }
    fn fetch_raw(&mut self, _mailbox: &str, _id: &crate::model::MessageId) -> Result<Vec<u8>> {
        Err(anyhow!("offline mode"))
    }
    fn set_seen(
        &mut self,
        _mailbox: &str,
        _id: &crate::model::MessageId,
        _seen: bool,
    ) -> Result<()> {
        Err(anyhow!("offline mode"))
    }
    fn delete(&mut self, _mailbox: &str, _id: &crate::model::MessageId) -> Result<()> {
        Err(anyhow!("offline mode"))
    }
    fn move_to(
        &mut self,
        _source: &str,
        _destination: &str,
        _id: &crate::model::MessageId,
    ) -> Result<()> {
        Err(anyhow!("offline mode"))
    }
}

/// Only the visible account watches its selected folder. Other accounts
/// continue monitoring their Inbox on the original dedicated connection.
/// Called every event-loop iteration so keyboard, mouse, worker results, and
/// account switches all use the same reconciliation path.
fn selected_idle_mailbox<'a>(
    visible: bool,
    connected: bool,
    current: Option<&'a str>,
    mailboxes: &[crate::model::Mailbox],
) -> Option<&'a str> {
    if !visible || !connected {
        return None;
    }
    current.filter(|name| {
        mailboxes.iter().any(|mailbox| {
            mailbox.name == *name && mailbox.role != crate::model::MailboxRole::Inbox
        })
    })
}

fn sync_selected_idle_watchers(app: &mut App) {
    for (index, account) in app.accounts.iter_mut().enumerate() {
        let selected = selected_idle_mailbox(
            index == app.account_index,
            account.capabilities.is_some(),
            account.current_mailbox.as_deref(),
            &account.mailboxes,
        );
        account.worker.set_selected_idle_mailbox(selected);
    }
}

fn create_workers(
    config: &Config,
    runtime_tx: SyncSender<RuntimeEvent>,
    offline: bool,
) -> Result<Vec<WorkerHandle>> {
    let mut workers = Vec::with_capacity(config.accounts.len());
    for (index, account) in config.accounts.iter().enumerate() {
        match create_worker(index, account, &runtime_tx, offline) {
            Ok(worker) => workers.push(worker),
            Err(error) => {
                // A late configuration error must not synchronously drop
                // previously spawned workers on the UI thread either.
                for worker in &mut workers {
                    worker.retire_for_reload();
                }
                return Err(error);
            }
        }
    }
    Ok(workers)
}

struct InputThread {
    stop: Arc<std::sync::atomic::AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl InputThread {
    fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for InputThread {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_input_thread(runtime_tx: SyncSender<RuntimeEvent>) -> InputThread {
    use std::sync::mpsc::TrySendError;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancelled = Arc::clone(&stop);
    let join = thread::Builder::new()
        .name("terminal-input".into())
        .spawn(move || {
            while !cancelled.load(Ordering::Acquire) {
                let event = match event::poll(Duration::from_millis(100)) {
                    Ok(false) => continue,
                    Ok(true) if cancelled.load(Ordering::Acquire) => break,
                    Ok(true) => event::read().map(RuntimeEvent::Input),
                    Err(error) => Err(error),
                };
                let failed = event.is_err();
                let mut pending = event.unwrap_or(RuntimeEvent::InputStopped);
                loop {
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    match runtime_tx.try_send(pending) {
                        Ok(()) => break,
                        Err(TrySendError::Full(event)) => {
                            pending = event;
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(TrySendError::Disconnected(_)) => return,
                    }
                }
                if failed {
                    break;
                }
            }
        })
        .expect("failed to spawn terminal input thread");
    InputThread {
        stop,
        join: Some(join),
    }
}

/// Preserve the original session lease while waiting for delayed messages.
/// No terminal input or UI redraws. Reopening jerc takes the lease back only
/// after every submitted write is acknowledged. An ordinary drain remains
/// bounded; a durable delayed send can wait indefinitely for its due time.
#[cfg(unix)]
fn drain_mail_work(app: &mut App, rx: &Receiver<RuntimeEvent>, epoch: &AtomicU64, detached: bool) {
    let mut end = Instant::now() + Duration::from_secs(90);
    let mut next_pump = Instant::now();
    let mut next_reconnect = Instant::now();
    loop {
        let waiting = detached && app.has_scheduled_background_work();
        let now = Instant::now();
        if waiting {
            // Leave time for acknowledgements after the last delayed send is
            // posted (its durable state changes from Queued to NeedsReview).
            end = now + Duration::from_secs(90);
        } else if now >= end {
            break;
        }
        if background::reopen_requested() && !app.has_unacknowledged_background_writes() {
            break;
        }
        if waiting && now >= next_reconnect {
            app.reconnect_offline_accounts();
            next_reconnect = now + Duration::from_secs(10);
        }
        app.commit_due_mail_actions(now);
        if now >= next_pump {
            app.pump_background_queues();
            // Avoid a rapid loop while waiting hours or days for a send.
            next_pump = app.scheduled_outbox_deadline()
                .unwrap_or(now + Duration::from_secs(1))
                .min(now + Duration::from_secs(1));
        }
        if !app.has_background_mail_work() {
            break;
        }
        // Check the lease handoff at least once a second. The foreground
        // launcher waits five seconds for this process to release its lock.
        let timeout = (if waiting { next_pump.min(next_reconnect) } else { end.min(next_pump) })
            .saturating_duration_since(Instant::now())
            .clamp(Duration::from_millis(10), Duration::from_secs(1));
        match rx.recv_timeout(timeout) {
            Ok(event) => match unwrap_current_worker_event(event, epoch.load(Ordering::Acquire)) {
                Some(RuntimeEvent::Worker(event)) => app.handle_worker_event(event),
                Some(RuntimeEvent::ForegroundWorker { generation, event }) => {
                    app.handle_foreground_worker_event(generation, event);
                }
                _ => {}
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    app.checkpoint_after_background_drain();
    if app.has_unacknowledged_background_writes() {
        background::record_interrupted_drain();
    }
}

/// Linux CLOCK_MONOTONIC does not count time suspended, whereas wall time
/// normally does. A large wall-vs-monotonic gap is a best-effort resume hint.
/// Also used on other hosts where these clocks have different sleep behavior.
struct ResumeGapDetector {
    last_wall: SystemTime,
    last_monotonic: Instant,
}

impl ResumeGapDetector {
    fn new() -> Self {
        Self {
            last_wall: SystemTime::now(),
            last_monotonic: Instant::now(),
        }
    }

    fn check(&mut self, wall: SystemTime, monotonic: Instant) -> bool {
        let wall_elapsed = wall.duration_since(self.last_wall).unwrap_or_default();
        let monotonic_elapsed = monotonic.saturating_duration_since(self.last_monotonic);
        self.last_wall = wall;
        self.last_monotonic = monotonic;
        // Ignore normal scheduling jitter and modest NTP clock changes.
        wall_elapsed.saturating_sub(monotonic_elapsed) >= Duration::from_secs(20)
    }
}

fn event_loop(
    terminal: &mut AppTerminal,
    app: &mut App,
    runtime_rx: &Receiver<RuntimeEvent>,
    runtime_tx: SyncSender<RuntimeEvent>,
    active_epoch: Arc<AtomicU64>,
    oauth_cleanup_jobs: &mut Vec<thread::JoinHandle<()>>,
    options: EventLoopOptions,
) -> Result<()> {
    let EventLoopOptions {
        offline,
        mut open_first_message,
    } = options;

    // Animation is deadline-driven instead of timeout-driven.  The old loop only
    // advanced smooth scrolling when recv_timeout() *timed out*, so a steady
    // stream of worker events (mailbox STATUS refreshes are a common example)
    // could starve Ctrl-j/Ctrl-k for hundreds of milliseconds.
    let mut next_animation_frame = Instant::now();
    let mut next_spinner_frame = Instant::now();
    let mut next_inbox_poll = Instant::now() + app.inbox_poll_interval();
    let mut next_reconnect = Instant::now() + Duration::from_secs(10);
    let mut next_recovery_check = Instant::now() + Duration::from_secs(2);
    let mut next_size_check = Instant::now() + TERMINAL_SIZE_RECHECK;
    let mut next_notice_maintenance = Instant::now() + Duration::from_secs(30);
    let mut next_scheduled_outbox = Instant::now();
    let mut resume_detector = ResumeGapDetector::new();
    let mut notification_children = Vec::new();

    while !app.should_quit {
        reap_notification_children(&mut notification_children);
        sync_selected_idle_watchers(app);
        app.flush_contacts(false);
        if app.flush_panel_widths(false) {
            render(terminal, app)?;
        }
        if !offline && resume_detector.check(SystemTime::now(), Instant::now()) {
            // Resume can leave IMAP sockets unusable while monotonic timers
            // still think they have plenty of time. Reconnect read-only
            // sessions immediately; never detach an unacknowledged write.
            app.handle_system_resume();
            next_recovery_check = Instant::now() + Duration::from_secs(2);
            next_reconnect = Instant::now() + Duration::from_secs(10);
            next_inbox_poll = Instant::now() + app.inbox_poll_interval();
        }
        let now = Instant::now();
        if now >= next_size_check {
            next_size_check = now + TERMINAL_SIZE_RECHECK;
            if refresh_terminal_size(terminal, app)? {
                render(terminal, app)?;
            }
        }
        if !offline && now >= next_scheduled_outbox {
            app.pump_scheduled_outbox();
            next_scheduled_outbox = now + Duration::from_millis(250);
        }
        if app.commit_due_mail_actions(now) {
            render(terminal, app)?;
        }
        if now >= next_notice_maintenance {
            next_notice_maintenance = now + Duration::from_secs(30);
            let checkpoint_changed = app.retry_completed_journal_checkpoints();
            let notice_changed = app.prune_stale_notice_metadata();
            if checkpoint_changed || notice_changed {
                render(terminal, app)?;
            }
        }
        // Observe pending alerts before status expiration can replace them.
        let toast_changed = app.refresh_toasts(Instant::now());
        let status_changed = app.expire_status();
        if toast_changed || status_changed {
            render(terminal, app)?;
        }
        if !offline && now >= next_recovery_check {
            app.recover_stalled_foreground_accounts();
            next_recovery_check = now + Duration::from_secs(2);
        }
        if !offline && now >= next_reconnect {
            app.reconnect_offline_accounts();
            next_reconnect = now + Duration::from_secs(10);
        }
        if !offline && now >= next_inbox_poll {
            app.poll_inboxes();
            next_inbox_poll = now + app.inbox_poll_interval();
        }
        if app.refresh_toasts(Instant::now()) {
            render(terminal, app)?;
        }
        if app.animation_active() {
            let now = Instant::now();
            if now >= next_animation_frame {
                let tick = Instant::now();
                app.advance_animation();
                next_animation_frame = now + app.animation_frame_interval();
                render(terminal, app)?;
                // Includes animation-state updates and terminal drawing. The
                // separate render marker isolates the paint/layout portion.
                crate::perf::record("ui_animation_tick", None, tick.elapsed(), true);
                continue;
            }
        } else {
            next_animation_frame = Instant::now();
        }

        // Spin during background mailbox synchronization even if no IMAP
        // event arrives for several seconds. This is only a footer animation;
        // the mail list and reader continue accepting input normally.
        let setup_busy = app
            .setup
            .as_ref()
            .is_some_and(|wizard| wizard.authenticating || wizard.discovering);
        let mail_sync_busy = app.syncing_with_server();
        if setup_busy || mail_sync_busy {
            if Instant::now() >= next_spinner_frame {
                if setup_busy && let Some(wizard) = app.setup.as_mut() {
                    wizard.spin();
                }
                if mail_sync_busy {
                    app.advance_sync_spinner();
                }
                next_spinner_frame = Instant::now() + Duration::from_millis(120);
                render(terminal, app)?;
                continue;
            }
        } else {
            next_spinner_frame = Instant::now();
        }

        let deadline = if offline {
            next_size_check
        } else {
            next_inbox_poll
                .min(next_reconnect)
                .min(next_recovery_check)
                .min(next_size_check)
        };
        let deadline = deadline.min(next_notice_maintenance);
        let deadline = if offline {
            deadline
        } else {
            app.scheduled_outbox_deadline()
                .map_or(deadline, |due| deadline.min(due.max(next_scheduled_outbox)))
        };
        let deadline = if app.animation_active() {
            deadline.min(next_animation_frame)
        } else {
            deadline
        };
        let deadline = if setup_busy || mail_sync_busy {
            deadline.min(next_spinner_frame)
        } else {
            deadline
        };
        let deadline = app
            .mail_undo_deadline()
            .map_or(deadline, |due| deadline.min(due));
        let deadline = app
            .panel_width_save_deadline()
            .map_or(deadline, |due| deadline.min(due));
        let deadline = app
            .contact_save_deadline()
            .map_or(deadline, |due| deadline.min(due));
        let deadline = app
            .status_expiration_deadline()
            .map_or(deadline, |due| deadline.min(due));
        let deadline = app
            .toast_deadline()
            .map_or(deadline, |due| deadline.min(due));
        // Only wake for child reaping while there are notification processes.
        let deadline = if notification_children.is_empty() {
            deadline
        } else {
            deadline.min(Instant::now() + Duration::from_secs(1))
        };
        let received =
            match runtime_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(anyhow::anyhow!("runtime event channel closed"));
                }
            };

        let Some(event) = received else {
            // Do not advance here. The deadline check at the top of the next
            // iteration owns animation progress, which also prevents event load
            // from postponing a due frame.
            continue;
        };
        let Some(event) = unwrap_current_worker_event(event, active_epoch.load(Ordering::Acquire))
        else {
            continue;
        };

        let background_update = matches!(
            &event,
            RuntimeEvent::Worker(_)
                | RuntimeEvent::ForegroundWorker { .. }
                | RuntimeEvent::MailImage(_)
        );
        let mut redraw = true;
        match event {
            RuntimeEvent::Input(event::Event::Key(key))
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
            {
                app.handle_key(key);
            }
            RuntimeEvent::Input(event::Event::Key(_)) => continue,
            RuntimeEvent::Input(event::Event::Resize(_, _)) => {
                // Query once rather than applying a potentially stale queued
                // resize event. Mouse hit-testing uses the last painted area.
                next_size_check = Instant::now() + TERMINAL_SIZE_RECHECK;
                redraw = refresh_terminal_size(terminal, app)?;
            }
            RuntimeEvent::Input(event::Event::Mouse(mouse)) => {
                if matches!(mouse.kind, event::MouseEventKind::Moved) && !app.mouse_hover_active() {
                    continue;
                }
                let size = terminal.get_frame().area();
                if !app.handle_mouse_redraw(mouse, size.width, size.height) {
                    continue;
                }
            }
            RuntimeEvent::Input(_) => continue,
            RuntimeEvent::Worker(event) => redraw = app.handle_worker_event_redraw(event),
            RuntimeEvent::ScopedWorker { .. } => unreachable!("nested worker epoch"),
            RuntimeEvent::ForegroundWorker { generation, event } => {
                redraw = app.handle_foreground_worker_event(generation, event);
            }
            RuntimeEvent::MailImage(event) => redraw = app.handle_mail_image_event(event),
            RuntimeEvent::SetupDiscovered { email, result } => app.setup_discovered(email, result),
            RuntimeEvent::SetupLoginFinished { request_id, result } => {
                app.setup_login_finished(request_id, result);
            }
            RuntimeEvent::AccountCleanupFailed { name, error } => {
                app.status = crate::app::StatusLine::error(format!(
                    "Local account cleanup incomplete for {name}: {error}"
                ));
            }
            RuntimeEvent::InputStopped => break,
        }

        if app.should_quit {
            break;
        }
        redraw |= app.refresh_toasts(Instant::now());

        if open_first_message && app.open_cli_first_message() {
            open_first_message = false;
            redraw = true;
        }

        if std::mem::take(&mut app.setup_reload_requested) {
            // A write may have reached the remote server even if its ACK is
            // still queued. Keep processing events until every write is
            // acknowledged; never re-run or silently discard it on reload.
            if app.has_waiting_mail_actions()
                || app.has_detached_send()
                || app
                    .accounts
                    .iter()
                    .any(|account| account.worker.has_unacknowledged_writes())
            {
                app.setup_reload_requested = true;
                continue;
            }
            let next_epoch = active_epoch.load(Ordering::Acquire) + 1;
            let worker_tx =
                scoped_worker_sender(runtime_tx.clone(), Arc::clone(&active_epoch), next_epoch);
            app.flush_panel_widths(true);
            let result = Config::load_or_empty(Some(&app.setup_config_path))
                .and_then(validate_account_configuration)
                .and_then(|(config, warnings)| {
                    let workers = create_workers(&config, worker_tx, offline)?;
                    Ok((config, workers, warnings))
                });
            match result {
                Ok((config, workers, warnings)) => {
                    // Turn on the new epoch before disposing of the old App.
                    // Old results already queued are also filtered by epoch.
                    active_epoch.store(next_epoch, Ordering::Release);
                    app.flush_contacts(true);
                    app.retry_completed_journal_checkpoints();
                    let mut fresh = App::new(&config, workers);
                    fresh.background_quit_allowed = app.background_quit_allowed;
                    fresh.attach_setup_sender(runtime_tx.clone());
                    fresh.account_index = fresh.accounts.len().saturating_sub(1);
                    fresh.startup_warnings.extend(warnings);
                    // Account reload must not require acknowledging the same
                    // queue notice a second time within this session.
                    fresh.acknowledged_warning_keys = app.acknowledged_warning_keys.clone();
                    // Loading begins as soon as setup has durably saved the
                    // account. Keep the confirmation in front of the new App;
                    // Open Account dismisses it without restarting the workers.
                    if let Some(mut wizard) = app.setup.take().filter(|wizard| wizard.saved) {
                        wizard.account_loaded = true;
                        wizard.error = false;
                        wizard.message.clear();
                        fresh.setup = Some(wizard);
                    }
                    let mut old = std::mem::replace(app, fresh);
                    app.inherit_image_runtime(&mut old);
                    app.inherit_notification_sound(&old);
                    app.inherit_toasts(&mut old);
                    for account in &mut old.accounts {
                        account.worker.retire_for_reload();
                    }
                    let removed_accounts = std::mem::take(&mut old.pending_account_cleanup);
                    drop(old);
                    // Retire credentials synchronously (only atomics, no I/O).
                    // The background job waits for in-flight refreshes before
                    // reading final tokens or purging files. Never block the UI
                    // on a remote OAuth request or a refresh held by a worker.
                    let retired_accounts: Vec<_> = removed_accounts
                        .into_iter()
                        .map(|removed| {
                            let generation = crate::oauth::retire_account_token(&removed);
                            (removed, generation)
                        })
                        .collect();
                    for (removed, generation) in retired_accounts {
                        let remaining = config.accounts.clone();
                        let sender = runtime_tx.clone();
                        let join = std::thread::Builder::new()
                            .name("jerc-account-cleanup".into())
                            .spawn(move || {
                                let result = crate::oauth::with_retired_account_lock(
                                    &removed,
                                    generation,
                                    || {
                                        let revoke =
                                            crate::oauth::OAuthSettings::prepare_revocation(
                                                &removed, &remaining,
                                            );
                                        let cleanup = crate::setup::purge_local_account_data(
                                            &removed, &remaining,
                                        );
                                        (revoke, cleanup)
                                    },
                                );
                                let Some((revoke, cleanup)) = result else {
                                    return; // A new login superseded this cleanup.
                                };
                                if let Err(error) = cleanup {
                                    let _ = sender.try_send(RuntimeEvent::AccountCleanupFailed {
                                        name: removed.name.clone(),
                                        error: format!("{error:#}"),
                                    });
                                }
                                if removed.oauth.is_some() && revoke.is_none() {
                                    crate::perf::record(
                                        "oauth_revoke_skipped",
                                        None,
                                        Duration::ZERO,
                                        false,
                                    );
                                }
                                if let Some(job) = revoke {
                                    let started = Instant::now();
                                    let result = job.revoke();
                                    crate::perf::record(
                                        "oauth_revoke",
                                        None,
                                        started.elapsed(),
                                        result.is_ok(),
                                    );
                                }
                            });
                        match join {
                            Ok(join) => oauth_cleanup_jobs.push(join),
                            Err(error) => {
                                app.status = crate::app::StatusLine::error(format!(
                                    "Could not start local account cleanup: {error}"
                                ));
                            }
                        }
                    }
                    // Do not drain the global runtime queue: it contains
                    // input and *new* worker events too. Stale worker events
                    // are rejected by unwrap_current_worker_event instead.
                    if offline {
                        app.bootstrap_local_only(&config);
                    } else {
                        app.bootstrap();
                    }
                    render(terminal, app)?;
                    continue;
                }
                Err(error) => {
                    if let Some(wizard) = app.setup.as_mut() {
                        wizard.error = true;
                        wizard.message = format!("Saved, but could not load account: {error:#}");
                    }
                }
            }
        }

        // Each completed arrival notice selects at most one audio route.
        // Muting audio never suppresses the desktop notification itself.
        let mut fallback_bell = false;
        while let Some(notice) = app.take_new_mail_notice() {
            let sound_enabled = app.new_mail_sound_enabled();
            let file = if sound_enabled {
                notification_sound_file(&app.setup_config_path, app.new_mail_sound_file())
            } else {
                None
            };
            fallback_bell |= notify_new_mail(
                &notice,
                sound_enabled,
                app.new_mail_sound_name(),
                file.as_deref(),
                &mut notification_children,
            );
        }
        if fallback_bell {
            // Terminal bell: honors the user's terminal bell settings and
            // requires no external audio process or extra dependencies.
            terminal.backend_mut().write_all(b"\x07")?;
            terminal.backend_mut().flush()?;
        }

        // A key can start or reverse an animation. Draw its state immediately,
        // then make its first row eligible without waiting on unrelated traffic.
        if app.animation_active() && next_animation_frame <= Instant::now() {
            app.advance_animation();
            next_animation_frame = Instant::now() + app.animation_frame_interval();
            redraw = true;
        }
        // Worker completions may arrive in bursts while preloading bodies.
        // The animation deadline will paint them on the next ~100 Hz frame;
        // rendering once *per* completion can overwhelm a terminal and make
        // Ctrl-j/k stutter even though the mailbox worker is asynchronous.
        if background_update && app.animation_active() {
            continue;
        }
        if redraw {
            render(terminal, app)?;
        }
    }
    app.flush_panel_widths(true);
    app.flush_contacts(true);
    Ok(())
}

/// Fire-and-forget freedesktop notification. `notify-send` is the Wayland/X11
/// transport; the sound name is resolved by the user's active sound theme.
/// Never print GTK warnings over the alternate screen.
fn notification_excerpt(value: &str, limit: usize) -> String {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut excerpt = normalized.chars().take(limit).collect::<String>();
    if normalized.chars().count() > limit {
        excerpt.push('…');
    }
    excerpt
}

fn notification_text(notice: &NewMailNotice) -> (String, String) {
    let subject = notification_excerpt(&notice.subject, 100);
    let has_subject = !subject.is_empty();
    let title = if subject.is_empty() {
        format!("New email · {}", notice.account)
    } else {
        subject
    };
    let mut lines = Vec::new();
    if !notice.sender.is_empty() {
        lines.push(format!(
            "From: {}",
            notification_excerpt(&notice.sender, 80)
        ));
    }
    let excerpt = notification_excerpt(&notice.excerpt, 180);
    if !excerpt.is_empty() {
        lines.push(excerpt);
    }
    if notice.count > 1 && (has_subject || !lines.is_empty()) {
        lines.push(format!(
            "+{} more new messages · {}",
            notice.count - 1,
            notice.account
        ));
    }
    if lines.is_empty() {
        lines.push(format!(
            "{} new message(s) in {}",
            notice.count, notice.account
        ));
    }
    (title, lines.join("\n"))
}

fn sound_directory(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("sounds")
}

fn notification_sound_file(config_path: &Path, configured: Option<&str>) -> Option<PathBuf> {
    if let Some(file) = configured {
        let file = config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(file);
        return file.is_file().then_some(file);
    }
    // Deterministic when users put several files here. Prefer new-mail.*, then
    // lexicographically first supported audio file. Never download or overwrite.
    std::fs::read_dir(sound_directory(config_path))
        .ok()?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "oga" | "ogg" | "wav" | "flac"
                        )
                    })
        })
        .min_by_key(|path| {
            (
                path.file_stem().and_then(|stem| stem.to_str()) != Some("new-mail"),
                path.clone(),
            )
        })
}

fn reap_notification_children(children: &mut Vec<Child>) {
    children.retain_mut(|child| match child.try_wait() {
        Ok(Some(_)) => false,
        Ok(None) | Err(_) => true,
    });
}

/// Select exactly one audio route for a notice. A successful launch owns
/// the audio for that arrival; falling back after a child starts could play
/// a second sound if the child partially succeeds. Keep all launches nonblocking.
/// The desktop banner is sent exactly once, with sound suppressed unless the
/// selected route is a desktop sound theme. Return true only for terminal BEL.
fn dispatch_notification_audio<C>(
    context: &mut C,
    sound_enabled: bool,
    sound: &str,
    sound_file: Option<&Path>,
    play_file: impl FnOnce(&mut C, &Path) -> bool,
    send_notice: impl FnOnce(&mut C, Option<&str>) -> bool,
) -> bool {
    if !sound_enabled {
        send_notice(context, None);
        return false;
    }
    if sound_file.is_some_and(|file| play_file(context, file)) {
        send_notice(context, None);
        return false;
    }
    if !sound.trim().is_empty() {
        return !send_notice(context, Some(sound));
    }
    send_notice(context, None);
    true
}

fn play_notification_file(children: &mut Vec<Child>, file: &Path) -> bool {
    for player in ["pw-play", "paplay"] {
        if let Ok(child) = ProcessCommand::new(player)
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            children.push(child);
            return true;
        }
    }
    false
}

fn notification_sound_hint(sound: Option<&str>) -> String {
    match sound {
        Some(sound) => format!("string:sound-name:{sound}"),
        None => "boolean:suppress-sound:true".into(),
    }
}

fn send_desktop_notification(
    notice: &NewMailNotice,
    sound: Option<&str>,
    children: &mut Vec<Child>,
) -> bool {
    let (title, body) = notification_text(notice);
    let mut command = ProcessCommand::new("notify-send");
    command.args(["--app-name=jerc", "--icon=mail-unread"]);
    command.arg("--hint").arg(notification_sound_hint(sound));
    // Prevent a subject beginning with '-' from being interpreted as an option.
    command
        .arg("--")
        .arg(title)
        .arg(body)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(child) = command.spawn() {
        children.push(child);
        true
    } else {
        false
    }
}

fn notify_new_mail(
    notice: &NewMailNotice,
    sound_enabled: bool,
    sound: &str,
    sound_file: Option<&Path>,
    children: &mut Vec<Child>,
) -> bool {
    dispatch_notification_audio(
        children,
        sound_enabled,
        sound,
        sound_file,
        play_notification_file,
        |children, sound| send_desktop_notification(notice, sound, children),
    )
}

fn refresh_terminal_size(terminal: &mut AppTerminal, app: &mut App) -> Result<bool> {
    let size = terminal.size()?;
    let area = Rect::new(0, 0, size.width, size.height);
    if area == terminal.get_frame().area() {
        return Ok(false);
    }
    terminal.resize(area)?;
    app.invalidate_attachment_preview_layout();
    Ok(true)
}

fn render(terminal: &mut AppTerminal, app: &mut App) -> Result<()> {
    let started = Instant::now();
    let result = terminal.draw(|frame| ui::draw(frame, app));
    // Opt-in frame timing distinguishes terminal paint/layout jank from slow
    // network fetches. No message content or account information is logged.
    crate::perf::record("ui_render_frame", None, started.elapsed(), result.is_ok());
    result?;
    Ok(())
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableMouseCapture,
            SetCursorStyle::SteadyBar
        )?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            SetCursorStyle::DefaultUserShape,
            LeaveAlternateScreen
        );
    }
}

#[cfg(test)]
mod multi_account_tests;

#[cfg(test)]
mod selected_mailbox_idle_tests;

#[cfg(test)]
mod account_worker_epoch_tests;

#[cfg(test)]
mod new_mail_notification_tests;

#[cfg(test)]
mod resume_gap_tests;
