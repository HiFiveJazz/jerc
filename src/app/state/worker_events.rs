//! Worker event dispatch. Each event has one owner: mailbox sync, MIME,
//! outgoing mutations, or errors. The UI thread remains the sole owner of
//! application state; these handlers never mutate it from a worker thread.

use super::*;

mod content;
mod errors;
mod mailbox;
mod outgoing;

#[cfg(test)]
pub(super) fn is_pre_smtp_oauth_network_failure(error: &str) -> bool {
    crate::backend::legacy_kind(error) == crate::backend::ErrorKind::PreSmtpOAuth
}

#[cfg(test)]
pub(super) fn is_connection_failure(error: &str) -> bool {
    crate::backend::legacy_kind(error).is_connection_failure()
}

#[derive(Debug, Clone, Copy)]
enum EventGroup {
    Mailbox,
    Content,
    Outgoing,
    Errors,
}

impl App {
    pub fn handle_foreground_worker_event(&mut self, generation: u64, event: WorkerEvent) -> bool {
        if self
            .accounts
            .get(event.account)
            .is_none_or(|account| account.foreground_generation != generation)
        {
            return false;
        }
        if let Some(account) = self.accounts.get(event.account) {
            account
                .worker
                .acknowledge_foreground_event(event.request_id);
        }
        self.handle_worker_event_redraw(event)
    }

    /// Apply every event, even those that only populate caches. Only omit a
    /// frame for narrowly identified background work: never infer that an
    /// arbitrary worker completion is invisible from its account alone.
    pub(crate) fn handle_worker_event_redraw(&mut self, event: WorkerEvent) -> bool {
        let Some(account) = self.accounts.get(event.account) else {
            self.handle_worker_event(event);
            return true;
        };
        // A completion can unblock an original MIME fetch or update a notice.
        // Keep these paths conservative, as well as all mutation/error events.
        if self.pending_compose.is_some()
            || self.show_startup_warnings
            || self.manual_review_visible
            || !account.deferred_mutations.is_empty()
            || !account.outbox.is_empty()
        {
            self.handle_worker_event(event);
            return true;
        }
        match &event.kind {
            WorkerEventKind::MailboxStatus { name, .. } => {
                // STATUS may start LIST/SELECT, change the sidebar or announce
                // mail. Capture just the affected count and visible indicators.
                let name = name.clone();
                let owner = event.account;
                let counts = |app: &App| {
                    app.accounts[owner]
                        .mailboxes
                        .iter()
                        .find(|m| m.name == name)
                        .map(|m| (m.total, m.unread, m.counts_known))
                };
                let indicators = |app: &App| {
                    let active = app.account().map(|account| {
                        (
                            account.connecting,
                            account.mailboxes_loading,
                            account.messages_loading,
                            account.page_inflight.is_some(),
                            account.is_loading_body(),
                        )
                    });
                    (active, app.new_mail_count())
                };
                let before = counts(self);
                let before_indicators = indicators(self);
                let status = (self.status.text.clone(), self.status.is_error);
                self.handle_worker_event(event);
                before != counts(self)
                    || before_indicators != indicators(self)
                    || status.0 != self.status.text
                    || status.1 != self.status.is_error
            }
            WorkerEventKind::MailboxWarmed { .. }
            | WorkerEventKind::MailboxWarmFailed { .. }
            | WorkerEventKind::NewMailPreview { .. } => {
                self.handle_worker_event(event);
                false
            }
            WorkerEventKind::BodyPrefetched { mailbox, body } => {
                // The list may show attachment subtitles from *any* cached
                // body. A newly inserted/evicted body can change row heights,
                // not just the selected preview. Keep that path conservative.
                let duplicate_or_stale = account.current_mailbox.as_deref()
                    != Some(mailbox.as_str())
                    || account.unverified_mailboxes.contains(mailbox)
                    || !account.messages.iter().any(|m| m.id == body.id)
                    || account.bodies.contains_key(&body.id);
                let active = event.account == self.account_index;
                let before_loading = self.account().is_some_and(AccountState::is_loading_body);
                self.handle_worker_event(event);
                (active && !duplicate_or_stale)
                    || before_loading != self.account().is_some_and(AccountState::is_loading_body)
            }
            _ => {
                self.handle_worker_event(event);
                true
            }
        }
    }

    pub fn handle_worker_event(&mut self, event: WorkerEvent) {
        if matches!(&event.kind, WorkerEventKind::ScheduleSubmitted(_) | WorkerEventKind::ScheduleChecked { .. }) {
            self.handle_schedule_worker_event(event);
            return;
        }
        if let WorkerEventKind::MailboxEdited { edit, result } = &event.kind {
            self.finish_mailbox_edit(event.account, event.request_id, edit, result);
            return;
        }
        if self.handle_patch_export_event(&event) {
            return;
        }
        if let WorkerEventKind::AutocryptResult(result) = &event.kind {
            self.status = match result {
                Ok(message) => StatusLine::info(message.clone()),
                Err(message) => StatusLine::error(message.clone()),
            };
            return;
        }
        let group = match &event.kind {
            WorkerEventKind::AutocryptResult(_) | WorkerEventKind::MailboxEdited { .. }
            | WorkerEventKind::ScheduleSubmitted(_) | WorkerEventKind::ScheduleChecked { .. } => unreachable!(),

            WorkerEventKind::Connected { .. }
            | WorkerEventKind::Mailboxes(..)
            | WorkerEventKind::MailboxChanged { .. }
            | WorkerEventKind::AccountChanged
            | WorkerEventKind::MailboxStatus { .. }
            | WorkerEventKind::NewMailPreview { .. }
            | WorkerEventKind::MailboxOpened { .. }
            | WorkerEventKind::MailboxQueried { .. }
            | WorkerEventKind::ThreadDiscovered { .. }
            | WorkerEventKind::ThreadDiscoveryFailed
            | WorkerEventKind::MailboxOpenFailed { .. }
            | WorkerEventKind::MailboxWarmed { .. }
            | WorkerEventKind::MailboxWarmFailed { .. } => EventGroup::Mailbox,
            WorkerEventKind::BodyLoadFailed { .. }
            | WorkerEventKind::BodyLoaded(..)
            | WorkerEventKind::BodyPrefetched { .. }
            | WorkerEventKind::AttachmentsLoaded { .. }
            | WorkerEventKind::RemoteAttachmentsListed { .. }
            | WorkerEventKind::RemoteAttachmentCompleted(_)
            | WorkerEventKind::DraftPrepared { .. }
            | WorkerEventKind::ComposePrepared { .. }
            | WorkerEventKind::MessageExported { .. } => EventGroup::Content,
            WorkerEventKind::FlagColorChanged { .. }
            | WorkerEventKind::SeenChanged { .. }
            | WorkerEventKind::MutationComplete
            | WorkerEventKind::MutationMoved { .. }
            | WorkerEventKind::DraftSaveFailed { .. }
            | WorkerEventKind::DraftSaved { .. }
            | WorkerEventKind::MessageSent { .. } => EventGroup::Outgoing,
            WorkerEventKind::Error(..) | WorkerEventKind::Stopped => EventGroup::Errors,
        };
        match group {
            EventGroup::Mailbox => self.handle_mailbox_event(event),
            EventGroup::Content => self.handle_content_event(event),
            EventGroup::Outgoing => self.handle_outgoing_event(event),
            EventGroup::Errors => self.handle_errors_event(event),
        }
        // Retry an immediately-opened composer after the mailbox's authoritative
        // identity is known, without waiting for another keypress.
        if matches!(group, EventGroup::Mailbox | EventGroup::Content) {
            self.try_prepare_open_composer();
        }
    }
}
