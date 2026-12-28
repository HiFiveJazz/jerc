//! Quit handoff and the narrow set of operations a detached process drains.
use super::*;
use crate::outgoing::outbox::SendState;

impl App {
    pub(super) fn request_background_quit(&mut self) {
        self.flush_contacts(true);
        if self.contacts_dirty && self.contacts_writable {
            return;
        }
        if let Err(error) = self.checkpoint_send_for_background_quit() {
            self.status = StatusLine::error(format!("Cannot save outgoing email: {error:#}"));
            return;
        }
        if let Err(error) = self.save_undo_checkpoint() {
            self.status = StatusLine::error(format!("Cannot save undo history: {error}"));
            return;
        }
        self.should_quit = true;
    }

    /// A durable delayed send remains a reason to retain the detached
    /// session, including while disconnected or not yet due.
    #[cfg(any(unix, test))]
    pub(crate) fn has_scheduled_background_work(&self) -> bool {
        self.accounts.iter().any(|account| account.outbox.iter().any(|entry|
            entry.state == SendState::Queued && entry.not_before_ms.is_some()))
    }

    #[cfg(any(unix, test))]
    pub(crate) fn has_background_mail_work(&self) -> bool {
        self.has_scheduled_background_work()
            || self.pending_send.is_some()
            || self.mail_undo_deadline().is_some()
            || self.accounts.iter().any(|account| {
                account.worker.has_unacknowledged_writes()
                    || (account.capabilities.is_some() && !account.queued_seen.is_empty())
                    || (account.capabilities.is_some()
                        && (account
                            .outbox
                            .iter()
                            .any(|entry| entry.state == SendState::Queued
                                && entry.remaining_delay() <= Duration::from_secs(15))
                            || account
                                .deferred_mutations
                                .iter()
                                .any(|entry| entry.state == cache::DeferredMutationState::Queued)))
            })
    }

    #[cfg(unix)]
    pub(crate) fn has_unacknowledged_background_writes(&self) -> bool {
        self.pending_send.is_some()
            || self
                .accounts
                .iter()
                .any(|account| account.worker.has_unacknowledged_writes()
                    || (account.capabilities.is_some() && !account.queued_seen.is_empty()))
    }

    #[cfg(unix)]
    pub(crate) fn pump_background_queues(&mut self) {
        for account in &mut self.accounts {
            account.pump_outbox();
            account.pump_deferred_mutations();
            account.pump_queued_seen();
        }
    }

    /// Delayed outgoing messages must also resume on ordinary startup if the
    /// previous process died before its scheduled send time.
    pub(crate) fn pump_scheduled_outbox(&mut self) {
        for account in &mut self.accounts {
            if account.capabilities.is_none() {
                account.offline_notice_sends.extend(account.outbox.iter().filter(|entry|
                    entry.state == SendState::Queued && entry.remaining_delay().is_zero())
                    .map(|entry| entry.id.clone()));
            }
            if account.outbox.iter().any(|entry| {
                entry.state == SendState::Queued
                    && entry.not_before_ms.is_some()
                    && (entry.remaining_delay().is_zero() || entry.try_server_schedule)
            }) {
                account.pump_outbox();
            }
            account.reconcile_due_server_schedules(false);
        }
    }

    pub(crate) fn scheduled_outbox_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        self.accounts
            .iter()
            .filter(|account| account.capabilities.is_some() && account.inflight_outbox.is_empty())
            .filter_map(|account| {
                account
                    .outbox
                    .iter()
                    .filter(|entry| entry.state == SendState::Queued && entry.not_before_ms.is_some())
                    .min_by_key(|entry| entry.not_before_ms)
            })
            // A full queue or clock change must not create a UI busy loop.
            .map(|entry| {
                now + if entry.try_server_schedule { Duration::from_millis(100) } else { entry.remaining_delay()
                    .clamp(Duration::from_millis(100), Duration::from_secs(10)) }
            })
            .min()
    }

    #[cfg(unix)]
    pub(crate) fn checkpoint_after_background_drain(&mut self) {
        self.retry_completed_journal_checkpoints();
        self.flush_contacts(true);
        let _ = self.save_undo_checkpoint();
    }
}

#[cfg(test)]
#[path = "background_actions_tests.rs"]
mod tests;
