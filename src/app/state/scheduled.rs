//! Inspect and cancel only unsent, durable scheduled messages.
use super::*;
use anyhow::Context;
use crate::outgoing::outbox::SendState;

#[derive(Clone)]
pub(crate) struct ScheduledRow {
    owner: usize,
    id: String,
    pub(crate) sender: String,
    pub(crate) subject: String,
    pub(crate) date: String,
    due: u64,
    pub(crate) remote: bool,
    pub(crate) verified: bool,
    pub(crate) experimental: bool,
}

#[derive(Default)]
pub(crate) struct ScheduledView {
    pub(crate) selected: usize,
    pub(crate) rows: Vec<ScheduledRow>,
    pub(crate) confirm: bool,
    pub(crate) scroll: usize,
    pub(crate) height: usize,
    pub(crate) smooth_target: Option<usize>,
    pub(crate) detail: bool,
    pub(crate) detail_scroll: u16,
    pub(crate) help: bool,
    pub(crate) help_query: String,
    pub(crate) help_selected: usize,
    pub(crate) help_scroll: usize,
    pending_g: bool,
}

impl AccountState {
    pub(super) fn reconcile_due_server_schedules(&mut self, force: bool) {
        let now = Instant::now();
        if self.capabilities.is_none() || (!force && self.next_server_schedule_check.is_some_and(|due| now < due)) {
            return;
        }
        self.next_server_schedule_check = Some(now + Duration::from_secs(60));
        for record in &self.outbox {
            if record.state != SendState::ServerScheduled || !record.remaining_delay().is_zero()
                || self.inflight_outbox.values().any(|id| id == &record.id) {
                continue;
            }
            let Some(submission) = record.server_submission.clone() else { continue; };
            if let Ok(id) = self.worker.post(ActionKind::CheckSchedule { submission, cancel: false }) {
                self.inflight_outbox.insert(id, record.id.clone());
            }
        }
    }
}

impl App {
    pub(super) fn open_scheduled_view(&mut self) {
        // Reconcile server-owned submissions on open and explicit refresh.
        // A missing/ambiguous server record is never turned into a local send.
        for account in &mut self.accounts { account.reconcile_due_server_schedules(true); }
        self.rebuild_scheduled_view();
    }

    fn rebuild_scheduled_view(&mut self) {
        let mut view = ScheduledView::default();
        for (owner, account) in self.accounts.iter().enumerate() {
            for record in &account.outbox {
                if !matches!(record.state, SendState::Queued | SendState::ServerScheduled) {
                    continue;
                }
                let Some(due) = record.not_before_ms else { continue; };
                // Short undo-send delays are also durable, and can safely be
                // cancelled by the same mechanism while still queued.
                let time = DateTime::<Utc>::from_timestamp_millis(due.min(i64::MAX as u64) as i64)
                    .map(|date| date.with_timezone(&Local).format(if self.military_time { "%b %d %H:%M" } else { "%b %d %I:%M %p" }).to_string())
                    .unwrap_or_else(|| "invalid time".to_owned());
                view.rows.push(ScheduledRow {
                    owner, id: record.id.clone(), due, remote: record.state == SendState::ServerScheduled,
                    experimental: record.server_submission.as_deref().and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
                        .is_some_and(|receipt| receipt["provider"].as_str() == Some("graph")),
                    verified: record.server_submission.as_deref().and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
                        .is_some_and(|receipt| receipt["verified"].as_bool() == Some(true)),
                    sender: record.message.to.clone(),
                    subject: record.message.subject.clone(),
                    date: time,
                });
            }
        }
        view.rows.sort_by_key(|row| row.due);
        self.scheduled_view = Some(view);
        self.status = StatusLine::context("Scheduled Email");
    }

    pub(crate) fn scheduled_message(&self) -> Option<&OutgoingMessage> {
        let view = self.scheduled_view.as_ref()?;
        let row = view.rows.get(view.selected)?;
        self.accounts.get(row.owner)?.outbox.iter()
            .find(|entry| entry.id == row.id && matches!(entry.state, SendState::Queued | SendState::ServerScheduled))
            .map(|entry| &entry.message)
    }

    pub(super) fn handle_scheduled_key(&mut self, key: KeyEvent) {
        let Some(view) = self.scheduled_view.as_mut() else { return; };
        if view.help {
            if crate::app::help_palette::handle_help_key(key, SCHEDULED_HELP,
                &mut view.help_query, &mut view.help_selected, &mut view.help_scroll,
                crate::app::help_palette::HelpKeys::MODAL) { view.help = false; }
            return;
        }
        if key.code == KeyCode::Char('?') {
            view.help = true; view.help_query.clear(); view.help_selected = 0; view.help_scroll = 0;
            return;
        }
        if view.confirm {
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') => view.confirm = false,
                KeyCode::Enter | KeyCode::Char('y') => {
                    if let Some(row) = view.rows.get(view.selected).cloned() { self.cancel_scheduled(row); }
                }
                _ => {}
            }
            return;
        }
        if view.detail {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => view.detail = false,
                KeyCode::Char('j') | KeyCode::Down => view.detail_scroll = view.detail_scroll.saturating_add(1),
                KeyCode::Char('k') | KeyCode::Up => view.detail_scroll = view.detail_scroll.saturating_sub(1),
                KeyCode::PageDown => view.detail_scroll = view.detail_scroll.saturating_add(view.height.max(1) as u16),
                KeyCode::PageUp => view.detail_scroll = view.detail_scroll.saturating_sub(view.height.max(1) as u16),
                KeyCode::Char('g') => view.detail_scroll = 0,
                _ => {}
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('j' | 'k') => {
                    let delta = if key.code == KeyCode::Char('j') { SMOOTH_SCROLL_ROWS } else { -SMOOTH_SCROLL_ROWS };
                    view.smooth_target = Some(bounded_index(view.smooth_target.unwrap_or(view.selected), view.rows.len(), delta));
                }
                KeyCode::Char('r') => self.open_scheduled_view(),
                _ => {}
            }
            return;
        }
        view.smooth_target = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.scheduled_view = None,
            KeyCode::Up | KeyCode::Char('k') => view.selected = view.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => view.selected = (view.selected + 1).min(view.rows.len().saturating_sub(1)),
            KeyCode::PageUp => view.selected = view.selected.saturating_sub(view.height.max(1)),
            KeyCode::PageDown => view.selected = (view.selected + view.height.max(1)).min(view.rows.len().saturating_sub(1)),
            KeyCode::Char('g') if view.pending_g => { view.selected = 0; view.pending_g = false; }
            KeyCode::Char('g') => view.pending_g = true,
            KeyCode::Char('G') => view.selected = view.rows.len().saturating_sub(1),
            KeyCode::Enter if !view.rows.is_empty() => { view.detail = true; view.detail_scroll = 0; }
            KeyCode::Char('d') if !view.rows.is_empty() => {
                if view.rows.get(view.selected).is_some_and(|row| row.experimental) {
                    self.status = StatusLine::error("Graph cancellation unverified; inspect Outlook");
                } else {
                    view.confirm = true;
                }
            }
            KeyCode::Char('r') => self.open_scheduled_view(),
            _ => {}
        }
    }

    fn cancel_scheduled(&mut self, row: ScheduledRow) {
        if row.remote {
            let result = (|| -> anyhow::Result<()> {
                let account = self.accounts.get_mut(row.owner).context("account changed")?;
                anyhow::ensure!(account.capabilities.is_some()
                    && !account.inflight_outbox.values().any(|id| id == &row.id), "server unavailable or request in progress");
                let submission = account.outbox.iter().find(|entry| entry.id == row.id
                    && entry.state == SendState::ServerScheduled && entry.not_before_ms == Some(row.due))
                    .and_then(|entry| entry.server_submission.clone()).context("server submission no longer available")?;
                let id = account.worker.post(ActionKind::CheckSchedule { submission, cancel: true })
                    .map_err(|_| anyhow::anyhow!("mail worker busy"))?;
                account.inflight_outbox.insert(id, row.id);
                Ok(())
            })();
            if let Some(view) = &mut self.scheduled_view { view.confirm = false; }
            self.status = match result {
                Ok(()) => StatusLine::info("Waiting for server cancellation"),
                Err(error) => StatusLine::error(format!("Cannot cancel email: {error:#}")),
            };
            return;
        }
        let result = (|| -> anyhow::Result<()> {
            let account = self.accounts.get_mut(row.owner).context("account changed")?;
            anyhow::ensure!(!account.inflight_outbox.values().any(|id| id == &row.id)
                && account.outbox.iter().any(|entry| entry.id == row.id
                    && entry.state == SendState::Queued && entry.not_before_ms == Some(row.due)),
                "scheduled email is no longer waiting; cancellation refused");
            let next = account.outbox.iter().filter(|entry| entry.id != row.id).cloned().collect::<Vec<_>>();
            account.outbox_store.as_ref().context("outbox unavailable")?.save(&next)?;
            account.outbox = next;
            account.offline_notice_sends.remove(&row.id);
            Ok(())
        })();
        self.rebuild_scheduled_view();
        self.status = match result {
            Ok(()) => StatusLine::info("Scheduled email cancelled and discarded"),
            Err(error) => StatusLine::error(format!("Cannot cancel email: {error:#}")),
        };
    }
    /// Native scheduling and cancellation are committed only after a
    /// correlated acknowledgement. A lost acknowledgement is never replayed
    /// as a normal send.
    pub(super) fn handle_schedule_worker_event(&mut self, event: WorkerEvent) {
        let Some(account) = self.accounts.get_mut(event.account) else { return; };
        let Some(id) = account.inflight_outbox.remove(&event.request_id) else { return; };
        let Some(index) = account.outbox.iter().position(|record| record.id == id) else { return; };
        let mut next = account.outbox.clone();
        let status = match event.kind {
            WorkerEventKind::ScheduleSubmitted(Ok(Some(submission))) => {
                let receipt: serde_json::Value = serde_json::from_str(&submission).unwrap_or_default();
                let verified = receipt["verified"].as_bool() == Some(true);
                let filed = receipt["filed"].as_bool() == Some(true);
                next[index].server_submission = Some(submission);
                next[index].state = SendState::ServerScheduled;
                next[index].try_server_schedule = false;
                if receipt["provider"].as_str() == Some("graph") {
                    StatusLine::error("Experimental Graph submission accepted; delivery time unverified")
                } else if !verified {
                    StatusLine::error("Server accepted submission but delivery time is unverified; check Scheduled Email")
                } else if !filed {
                    StatusLine::notify("Scheduled on server; Sent filing unconfirmed")
                } else {
                    StatusLine::notify("Scheduled on server; jerc and device can be off")
                }
            }
            WorkerEventKind::ScheduleSubmitted(Ok(None)) => {
                next[index].state = SendState::Queued;
                next[index].try_server_schedule = false;
                StatusLine::notify(if self.background_quit_allowed {
                    "Scheduled locally; keep device awake and online"
                } else { "Scheduled locally; keep jerc running and online" })
            }
            WorkerEventKind::ScheduleSubmitted(Err(error)) => {
                if error.kind == crate::backend::ErrorKind::PreJmapSubmission {
                    // Proven no import or submission took place.
                    next[index].state = SendState::Queued;
                    account.mark_disconnected();
                    StatusLine::info("Server offline; schedule will retry when connected")
                } else {
                    StatusLine::error(format!("Schedule unconfirmed; check Notices before retrying: {error}"))
                }
            }
            WorkerEventKind::ScheduleChecked { cancel, result: Ok(true) } => {
                next.remove(index);
                if cancel { StatusLine::notify("Server confirmed cancellation") }
                else { StatusLine::info("Server submission finalized") }
            }
            WorkerEventKind::ScheduleChecked { result: Ok(false), .. } => return,
            WorkerEventKind::ScheduleChecked { result: Err(error), cancel } => {
                if !cancel && error.kind == crate::backend::ErrorKind::StaleState {
                    next[index].state = SendState::NeedsReview;
                }
                StatusLine::error(format!("Cannot verify server submission: {error}"))
            }
            _ => return,
        };
        let saved = account.outbox_store.as_ref().is_some_and(|store| store.save(&next).is_ok());
        if saved {
            account.outbox = next;
            account.offline_notice_sends.remove(&id);
        }
        // The on-disk NeedsReview marker protects against duplicate delivery
        // even if saving a positive server receipt fails.
        if self.scheduled_view.is_some() { self.rebuild_scheduled_view(); }
        self.status = if saved { status } else {
            StatusLine::error("Cannot save schedule acknowledgement; verify server before retrying")
        };
    }

}


pub(crate) const SCHEDULED_HELP: &[crate::app::HelpEntry] = &[
    crate::app::HelpEntry { category: "Navigation", key: "j", description: "move down" },
    crate::app::HelpEntry { category: "Navigation", key: "k", description: "move up" },
    crate::app::HelpEntry { category: "Navigation", key: "Down", description: "move down (arrow)" },
    crate::app::HelpEntry { category: "Navigation", key: "Up", description: "move up (arrow)" },
    crate::app::HelpEntry { category: "Navigation", key: "Ctrl-j", description: "smooth scroll down" },
    crate::app::HelpEntry { category: "Navigation", key: "Ctrl-k", description: "smooth scroll up" },
    crate::app::HelpEntry { category: "Navigation", key: "gg", description: "first email" },
    crate::app::HelpEntry { category: "Navigation", key: "G", description: "last email" },
    crate::app::HelpEntry { category: "Navigation", key: "PageUp", description: "page up" },
    crate::app::HelpEntry { category: "Navigation", key: "PageDown", description: "page down" },
    crate::app::HelpEntry { category: "Actions", key: "Enter", description: "inspect scheduled draft" },
    crate::app::HelpEntry { category: "Actions", key: "d", description: "cancel selected scheduled email" },
    crate::app::HelpEntry { category: "Actions", key: "r", description: "refresh scheduled list" },
    crate::app::HelpEntry { category: "Window", key: "Esc", description: "back / close" },
    crate::app::HelpEntry { category: "Window", key: "q", description: "close scheduled emails" },
    crate::app::HelpEntry { category: "Window", key: "?", description: "search scheduled shortcuts" },
    crate::app::HelpEntry { category: "Actions", key: "Ctrl-r", description: "refresh scheduled emails (alternate)" },
];
