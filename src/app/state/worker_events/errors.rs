//! Worker error and shutdown handling.

use super::*;

impl App {
    pub(super) fn handle_errors_event(&mut self, event: WorkerEvent) {
        let Some(account) = self.accounts.get_mut(event.account) else {
            return;
        };
        match event.kind {
            WorkerEventKind::Error(error) => {
                let _ = account.finish_flag_request(event.request_id, true);
                // A superseded LIST may finish *after* a newer connection.
                // Ignore its error rather than disconnecting the new session.
                if account.is_abandoned_list_request(event.request_id) {
                    return;
                }
                // Only explicitly classified pre-submission network failures
                // may be replayed without risking duplicate delivery.
                let safe_to_requeue = matches!(
                    error.kind,
                    crate::backend::ErrorKind::PreSmtpOAuth
                        | crate::backend::ErrorKind::PreJmapSubmission
                );
                let failed_connect = account.connect_request_id == Some(event.request_id);
                let failed_list = account.mailbox_list_request_id == Some(event.request_id);
                // STATUS and attachment downloads use independent read-only
                // IMAP sessions. Their failures must not invalidate a healthy
                // foreground SELECT/LIST or leave it stuck behind a retry.
                let failed_status = account.status_requests.finish(event.request_id);
                // The background worker prefixes STATUS errors. A late error
                // from a retired count request is not a foreground failure.
                if error.background_status && failed_status.is_none() {
                    return;
                }
                let failed_attachment =
                    self.attachment_pending_request_id == Some(event.request_id);
                if failed_connect {
                    account.connect_request_id = None;
                    account.connecting = false;
                }
                if failed_list {
                    account.mailbox_list_request_id = None;
                    account.mailboxes_loading = false;
                    account.push_list_inflight = false;
                }
                if failed_list || failed_connect {
                    account.sync_progress_at = None;
                }
                if failed_connect
                    || (error.kind.is_connection_failure()
                        && failed_status.is_none()
                        && !failed_attachment)
                {
                    account.mark_disconnected();
                }
                if failed_attachment {
                    self.attachment_pending_request_id = None;
                    self.attachment_pending = None;
                    self.attachment_source = None;
                    self.status = StatusLine::error(format!("could not load attachments: {error}"));
                    return;
                }
                if let Some(request) = failed_status {
                    // STATUS is best-effort and owns its own connection.
                    // Requeue the count refresh instead of tearing down an
                    // unrelated foreground page load, draft or SMTP send.
                    if account.mailboxes.iter().any(|mailbox| {
                        mailbox.name == request.name && mailbox.role == MailboxRole::Inbox
                    }) {
                        account.worker.retry_inbox_poll();
                    }
                    if request.reason == StatusReason::Refresh {
                        self.status = StatusLine::temporary(
                            format!("{}: Inbox check failed ({error})", account.name),
                            Duration::from_secs(4),
                        );
                    }
                    Self::pump_mailbox_status(account);
                    return;
                }
                // Correlate errors by request ID: a failed background action
                // must not silently unlock every other pending mail mutation.
                account.finish_mail_undo(event.request_id, None);
                let mutation_failed = account
                    .pending_mutation_labels
                    .remove(&event.request_id)
                    .is_some();
                // A bulk mutation may have succeeded for only some messages.
                // Reconcile both folders; never replay a destructive request.
                let destination = account
                    .pending_destination_refresh
                    .remove(&event.request_id)
                    .or_else(|| {
                        account
                            .inflight_deferred_mutations
                            .get(&event.request_id)
                            .and_then(|entry| match &entry.kind {
                                cache::DeferredMutationKind::Delete => None,
                                cache::DeferredMutationKind::Move { destination }
                                | cache::DeferredMutationKind::Spam { destination, .. }
                                | cache::DeferredMutationKind::Archive { destination }
                                | cache::DeferredMutationKind::Unarchive { destination } => {
                                    Some(destination.clone())
                                }
                            })
                    });
                if let Some(destination) = destination {
                    account.invalidate_remote_folder(&destination);
                    account.rewarm_mailbox(&destination);
                }
                let uncertain_offline_mutation =
                    account.finish_deferred_mutation(event.request_id, false);
                let failed_seen = account.pending_seen.iter().find_map(|(id, request_id)| {
                    (*request_id == event.request_id).then(|| id.clone())
                });
                if let Some(id) = &failed_seen {
                    account.pending_seen.remove(id);
                }
                if let Some((mailbox, _, _)) = account.pending_seen_counts.remove(&event.request_id)
                {
                    account.queue_count_reconciliation(&mailbox);
                    if account.current_mailbox.as_deref() == Some(mailbox.as_str()) {
                        let _ = account.request_mailbox_page(mailbox, 0);
                    }
                }
                if let Some(entry) = account.inflight_deferred_seen.remove(&event.request_id) {
                    account.queue_count_reconciliation(&entry.mailbox);
                    // SetSeen is idempotent; keep the desired value in the
                    // durable journal for a later verified connection.
                    account.persist_deferred_seen();
                }
                // A failure in an unrelated mutation/compose request must not
                // cancel a currently loading mailbox or email. Navigation has
                // dedicated error variants above and is correlated by ID.
                if account.page_request_id.is_none() {
                    account.messages_loading = false;
                    account.page_inflight = None;
                }
                if account.body_request_id.is_none() {
                    account.pending_bodies.clear();
                }
                if self.pending_compose.as_ref().is_some_and(|pending| {
                    pending.account == event.account && pending.request_id == event.request_id
                }) {
                    self.pending_compose = None;
                }
                let outbox_was_inflight = account.inflight_outbox.contains_key(&event.request_id);
                let outbox_requeued = outbox_was_inflight
                    && safe_to_requeue
                    && account.requeue_outbox_before_submission(event.request_id);
                if !outbox_requeued {
                    account.finish_outbox(event.request_id, false);
                }
                let uncertain_outbox_send = outbox_was_inflight && !outbox_requeued;
                let send_failed = self.pending_send == Some((event.account, event.request_id));
                if send_failed {
                    // Keep the detached draft regardless of the currently
                    // selected account. Never modify an unrelated editor.
                    self.pending_send = None;
                    self.pending_send_recovery = None;
                    if outbox_was_inflight {
                        // The original send now has a durable record, whether
                        // requeued or uncertain. Do not make a second copy.
                        self.detached_send = None;
                    }
                }
                if mutation_failed && let Some(name) = account.current_mailbox.clone() {
                    account.invalidate_current_cache();
                    let _ = account.request_mailbox_page(name, 0);
                }
                // STATUS failures are mailbox-local. Do not leave every other
                // folder stuck on an unknown count just because one provider
                // rejects STATUS for a special mailbox.
                Self::pump_mailbox_status(account);
                let message = if outbox_requeued {
                    "Network unavailable before submission; Outbox message remains queued for reconnect"
                        .to_owned()
                } else if uncertain_outbox_send {
                    format!(
                        "offline Outbox send result uncertain ({error}); verify Sent before retrying"
                    )
                } else if uncertain_offline_mutation {
                    format!(
                        "mailbox change result uncertain ({error}); kept for review, not retried automatically"
                    )
                } else if send_failed {
                    // SMTP may have accepted DATA before the transport failed.
                    // Do not auto-retry; keep the composer/draft intact.
                    format!(
                        "Email delivery uncertain: {error}; check Sent before retrying. Ctrl+n restores your draft"
                    )
                } else {
                    format!("{}: {error}", account.name)
                };
                self.status = if outbox_requeued {
                    StatusLine::notify_for(message, Duration::from_secs(5))
                } else {
                    StatusLine::temporary_error(message, Duration::from_secs(10))
                };
                if send_failed && safe_to_requeue && !outbox_was_inflight {
                    // Only a known pre-submission failure can automatically
                    // fall back to the durable Outbox. Use the original owner,
                    // not whichever account the user is browsing now.
                    self.submit_detached_send(true);
                }
            }
            WorkerEventKind::Stopped => {
                // There will be no further acknowledgement from this worker.
                // Its Outbox entries already durably say NeedsReview; remove
                // only the live IDs so progress ends and review is available.
                let journaled_send = self.pending_send.is_some_and(|(owner, request)| {
                    owner == event.account && account.inflight_outbox.contains_key(&request)
                });
                account.inflight_outbox.clear();
                account.connecting = false;
                account.connect_request_id = None;
                account.mark_disconnected();
                self.status = if self
                    .pending_send
                    .is_some_and(|(owner, _)| owner == event.account)
                {
                    self.pending_send = None;
                    self.pending_send_recovery = None;
                    if journaled_send {
                        self.detached_send = None;
                    }
                    StatusLine::temporary_error(
                        if journaled_send {
                            "Email delivery uncertain: mail worker stopped. Check Sent and Outbox review"
                        } else {
                            "Email delivery uncertain: mail worker stopped. Check Sent before retrying; Ctrl+n restores your draft"
                        },
                        Duration::from_secs(10),
                    )
                } else {
                    StatusLine::temporary_error(
                        format!("{}: mail worker stopped; restart Jerc", account.name),
                        Duration::from_secs(10),
                    )
                };
            }
            _ => unreachable!("worker event routed to wrong handler"),
        }
    }
}
