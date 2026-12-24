//! Seen flags, mailbox mutations, drafts and SMTP completions.

use super::*;

impl App {
    pub(super) fn handle_outgoing_event(&mut self, event: WorkerEvent) {
        // Only parse account identities when an event needs contact/recipient matching.
        let own_addresses = if matches!(&event.kind, WorkerEventKind::MessageSent { .. }) {
            self.accounts
                .iter()
                .filter_map(|a| a.from.parse::<lettre::message::Mailbox>().ok())
                .map(|a| a.email.to_string())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let Some(account) = self.accounts.get_mut(event.account) else {
            return;
        };
        match event.kind {
            WorkerEventKind::FlagColorChanged {
                mailbox,
                identity,
                ids,
                requested,
                color,
                error,
            } => {
                // Only acknowledged writes for the original generation may
                // change cached rows. JMAP email IDs are account-scoped.
                let retry = error.as_ref().is_some_and(|error| {
                    error.kind.is_connection_failure()
                        || error.kind == crate::backend::ErrorKind::RateLimited
                });
                let journal_result = account.finish_flag_request(event.request_id, retry);
                let checkpoint_ok = journal_result.is_ok();
                if error
                    .as_ref()
                    .is_some_and(|error| error.kind.is_connection_failure())
                {
                    account.mark_disconnected();
                }
                let completed = ids.len();
                let valid = account
                    .cache_identities
                    .get(&mailbox)
                    .is_some_and(|current| current.same_generation(&identity));
                if valid && !ids.is_empty() {
                    let ids: HashSet<_> = ids.into_iter().collect();
                    let same_account = |candidate: &CacheIdentity| match (&identity, candidate) {
                        (
                            CacheIdentity::Jmap { account_id: a, .. },
                            CacheIdentity::Jmap { account_id: b, .. },
                        ) => a == b,
                        _ => false,
                    };
                    let current = account.current_mailbox.clone();
                    if let Some(current) = current
                        && (current == mailbox
                            || account
                                .cache_identities
                                .get(&current)
                                .is_some_and(same_account))
                    {
                        for message in &mut account.messages {
                            if ids.contains(&message.id) {
                                message.flags.set_flag_color(color);
                            }
                        }
                        account.invalidate_sync_checkpoint(&current);
                        account.persist_current_cache();
                    }
                    for (name, cached) in &mut account.mailbox_cache {
                        if !cached.identity.as_ref().is_some_and(|cached_id| {
                            (name == &mailbox && cached_id.same_generation(&identity))
                                || same_account(cached_id)
                        }) {
                            continue;
                        }
                        let mut changed = false;
                        for message in cached
                            .messages
                            .iter_mut()
                            .chain(&mut cached.thread_messages)
                        {
                            if ids.contains(&message.id) {
                                message.flags.set_flag_color(color);
                                changed = true;
                            }
                        }
                        if changed {
                            if let Some(identity) = cached.identity.as_mut() {
                                identity.invalidate_checkpoint();
                            }
                            if let Some(writer) = &account.cache_writer {
                                writer.send(cache::Change::Folder(
                                    name.clone(),
                                    cached.for_persistence(),
                                ));
                            }
                        }
                    }
                    account.invalidate_sync_checkpoint(&mailbox);
                    if account.jmap {
                        account.pending_account_refresh = true;
                    }
                }
                self.status = if let Err(error) = journal_result {
                    StatusLine::error(format!("could not checkpoint flag queue: {error}"))
                } else if let Some(error) = error {
                    if retry && !account.deferred_flags.is_empty() {
                        StatusLine::temporary_error(
                            format!("flag change saved; retrying after reconnect: {error}"),
                            Duration::from_secs(5),
                        )
                    } else {
                        StatusLine::error(format!(
                            "flagged {completed}/{requested}: {error}; refresh to verify"
                        ))
                    }
                } else if !valid {
                    StatusLine::error("mailbox changed during flag update; refresh to verify")
                } else {
                    StatusLine::temporary(
                        format!("updated {completed} message flag(s)"),
                        Duration::from_secs(2),
                    )
                };
                if checkpoint_ok && !retry && account.capabilities.is_some() {
                    account.pump_deferred_flags();
                }
            }
            WorkerEventKind::SeenChanged { id, seen } => {
                // A pending write can finish after switching to another
                // mailbox, which clears the visible pending_seen map. Its
                // journal record is still correlated by the request ID.
                let matches_visible = account.pending_seen.get(&id) == Some(&event.request_id);
                let matches_count = account
                    .pending_seen_counts
                    .get(&event.request_id)
                    .is_some_and(|(_, pending, desired)| pending == &id && *desired == seen);
                if !matches_visible
                    && !matches_count
                    && !account
                        .inflight_deferred_seen
                        .get(&event.request_id)
                        .is_some_and(|pending| pending.id == id)
                {
                    return;
                }
                if matches_visible {
                    account.pending_seen.remove(&id);
                }
                if let Some(sent) = account.inflight_deferred_seen.remove(&event.request_id) {
                    account.queue_count_reconciliation(&sent.mailbox);
                    // The user may have toggled again while the write was in
                    // flight; keep that newer preference queued for replay.
                    if let Some(position) = account.deferred_seen.iter().position(|entry| {
                        entry.mailbox == sent.mailbox
                            && entry.validity == sent.validity
                            && entry.id == sent.id
                            && entry.seen == sent.seen
                    }) {
                        account.deferred_seen.remove(position);
                        account.persist_deferred_seen();
                    }
                    if account.current_mailbox.as_deref() == Some(sent.mailbox.as_str())
                        && account.imap_uid_validity(&sent.mailbox) == Some(sent.validity)
                    {
                        account.overlay_seen_flag(&sent.id, sent.seen);
                        account.overlay_deferred_seen();
                        account.persist_current_cache();
                    }
                    account.pump_deferred_seen();
                } else {
                    let source = account
                        .pending_seen_counts
                        .remove(&event.request_id)
                        .map(|(mailbox, _, _)| mailbox)
                        .or_else(|| account.current_mailbox.clone().filter(|_| matches_visible));
                    if let Some(source) = source {
                        account.queue_count_reconciliation(&source);
                        if account.current_mailbox.as_deref() == Some(source.as_str()) {
                            account.overlay_seen_flag(&id, seen);
                            account.persist_current_cache();
                        }
                    }
                    account.persist_mailboxes();
                }
                if account.jmap {
                    // Seen is shared by all JMAP mailbox memberships.
                    account.pending_account_refresh = true;
                }
                Self::pump_mailbox_status(account);
            }
            kind @ (WorkerEventKind::MutationComplete | WorkerEventKind::MutationMoved { .. }) => {
                let receipt = match kind {
                    WorkerEventKind::MutationMoved { receipt } => receipt,
                    _ => None,
                };
                account.finish_mail_undo(event.request_id, receipt);
                let destination = account
                    .inflight_deferred_mutations
                    .get(&event.request_id)
                    .and_then(|entry| match &entry.kind {
                        cache::DeferredMutationKind::Delete => None,
                        cache::DeferredMutationKind::Move { destination }
                        | cache::DeferredMutationKind::Archive { destination }
                        | cache::DeferredMutationKind::Unarchive { destination } => {
                            Some(destination.clone())
                        }
                    });
                let completed_journal = account.finish_deferred_mutation(event.request_id, true);
                let destination = destination.or_else(|| {
                    account
                        .pending_destination_refresh
                        .remove(&event.request_id)
                });
                if let Some(destination) = destination {
                    account.invalidate_remote_folder(&destination);
                    account.rewarm_mailbox(&destination);
                }
                // Only a tracked, completed mutation may resolve the pending
                // state. A background server-draft cleanup isn't a user action.
                if let Some(message) = account.pending_mutation_labels.remove(&event.request_id) {
                    self.status = StatusLine::temporary(message, Duration::from_secs(2));
                }
                if completed_journal && let Some(error) = &account.mutation_checkpoint_error {
                    self.status = StatusLine::temporary_error(
                        format!(
                            "mail change accepted; local journal save failed: {error}; do not repeat"
                        ),
                        Duration::from_secs(8),
                    );
                }
                account.pump_deferred_mutations();
                if account.jmap {
                    account.pending_account_refresh = true;
                }
                Self::pump_mailbox_status(account);
            }
            WorkerEventKind::DraftSaveFailed { mailbox, error } => {
                self.pending_draft_replacements
                    .remove(&(event.account, event.request_id));
                self.status = StatusLine::error(format!(
                    "saved locally only: uploading to {mailbox} failed ({error}); Ctrl+n resumes"
                ));
            }
            WorkerEventKind::DraftSaved { mailbox } => {
                let mut cleanup_warning = false;
                if let Some(source) = self
                    .pending_draft_replacements
                    .remove(&(event.account, event.request_id))
                    && source.mailbox == mailbox
                {
                    // A failed DELETE leaves a harmless duplicate draft, never data loss.
                    cleanup_warning = account
                        .worker
                        .post(ActionKind::Delete {
                            mailbox: source.mailbox,
                            id: source.id,
                        })
                        .is_err();
                }
                // Refresh cached Drafts on the next visit, or immediately if
                // the user is already browsing that folder.
                account.invalidate_remote_folder(&mailbox);
                account.rewarm_mailbox(&mailbox);
                if account.current_mailbox.as_deref() == Some(mailbox.as_str()) {
                    let _ = account.request_mailbox_page(mailbox.clone(), 0);
                }
                Self::pump_mailbox_status(account);
                self.status = if cleanup_warning {
                    StatusLine::error(
                        "draft saved, but old draft cleanup was not queued; check Drafts for duplicates",
                    )
                } else {
                    StatusLine::info(format!(
                        "draft saved in {mailbox}; Ctrl+n resumes editing local recovery copy"
                    ))
                };
            }
            WorkerEventKind::MessageSent {
                smtp_status,
                sent_mailbox,
                affected_mailboxes,
                sent_copy_saved,
                sent_copy_warning,
                sent_copy_disabled,
            } => {
                let queued_outbox = account.finish_outbox(event.request_id, true);
                if let Some(queued) = queued_outbox.as_ref()
                    && let Some((mailbox, id)) = &queued.draft_source
                {
                    // Only after SMTP acceptance, and backend still checks
                    // the UID generation before deleting the draft.
                    let _ = account.worker.post(ActionKind::Delete {
                        mailbox: mailbox.clone(),
                        id: id.clone(),
                    });
                }
                let completed_current_send =
                    self.pending_send == Some((event.account, event.request_id));
                if completed_current_send {
                    self.pending_send = None;
                }
                if completed_current_send
                    && self.contacts_writable
                    && let Some(composer) = &self.composer
                {
                    let mut changed = false;
                    for field in [&composer.to, &composer.cc, &composer.bcc] {
                        for (name, address) in recipients(field) {
                            if !own_addresses
                                .iter()
                                .any(|own| own.eq_ignore_ascii_case(&address))
                            {
                                changed |= self
                                    .contacts
                                    .upsert(&name, &address, false)
                                    .unwrap_or(false);
                            }
                        }
                    }
                    if changed {
                        self.contacts_dirty = true;
                        if self.contacts_save_due.is_none() {
                            self.contacts_save_due = Some(Instant::now() + Duration::from_secs(3));
                        }
                    }
                }
                // A successful SMTP submission makes our mailbox snapshots stale even
                // when the provider files Sent itself (Gmail), and especially when the
                // message was addressed back to this account. Force the next visit to
                // INBOX/Sent to come from the server rather than the in-memory cache.
                let mut refresh_current = None;
                let affected = account
                    .mailboxes
                    .iter()
                    .filter(|mailbox| {
                        matches!(mailbox.role, MailboxRole::Inbox | MailboxRole::Sent)
                            || affected_mailboxes.contains(&mailbox.name)
                            || sent_mailbox
                                .as_deref()
                                .is_some_and(|name| name == mailbox.name)
                    })
                    .map(|mailbox| mailbox.name.clone())
                    .collect::<Vec<_>>();
                for name in &affected {
                    account.invalidate_remote_folder(name);
                    if affected_mailboxes.contains(name)
                        || account
                            .mailboxes
                            .iter()
                            .any(|folder| folder.name == *name && folder.role == MailboxRole::Sent)
                    {
                        account.rewarm_mailbox(name);
                    }
                }
                account.queue_unknown_mailbox_statuses(sent_mailbox.as_deref());
                if account
                    .current_mailbox
                    .as_ref()
                    .is_some_and(|name| affected.iter().any(|affected| affected == name))
                {
                    refresh_current = account.current_mailbox.clone();
                }
                if let Some(name) = refresh_current {
                    let _ = account.request_mailbox_page(name, 0);
                }
                Self::pump_mailbox_status(account);

                if completed_current_send
                    && event.account == self.account_index
                    && let Some(source) = self
                        .composer
                        .as_ref()
                        .and_then(|composer| composer.draft_source.clone())
                {
                    // Retire the server-side draft only after SMTP accepted the
                    // outgoing message. A failure leaves the draft untouched.
                    let _ = account.worker.post(ActionKind::Delete {
                        mailbox: source.mailbox,
                        id: source.id,
                    });
                }
                if completed_current_send && self.resumed_draft_account == Some(event.account) {
                    if let Ok(root) = Self::postponed_drafts_root() {
                        let _ = crate::outgoing::drafts::delete_draft(&root, &account.name);
                    }
                    self.resumed_draft_account = None;
                }
                if completed_current_send && event.account == self.account_index {
                    self.composer = None;
                    self.pending_compose = None;
                }
                account.pump_outbox();
                let accepted = if smtp_status == "JMAP" {
                    "JMAP accepted".to_owned()
                } else {
                    format!("SMTP accepted ({smtp_status})")
                };
                self.status = if let Some(error) = account
                    .outbox_checkpoint_error
                    .as_ref()
                    .filter(|_| queued_outbox.is_some())
                {
                    let warning = sent_copy_warning
                        .as_ref()
                        .map_or_else(String::new, |warning| format!("; {warning}"));
                    StatusLine::temporary_error(
                        format!(
                            "{accepted}; local Outbox save failed: {error}; do not resend{warning}"
                        ),
                        Duration::from_secs(8),
                    )
                } else if let Some(warning) = sent_copy_warning {
                    StatusLine::temporary(format!("{accepted}; {warning}"), Duration::from_secs(8))
                } else if sent_copy_disabled {
                    StatusLine::temporary(
                        format!("{accepted}; Sent copy disabled"),
                        Duration::from_secs(5),
                    )
                } else if sent_copy_saved {
                    StatusLine::temporary(
                        format!("{accepted}; saved to Sent"),
                        Duration::from_secs(5),
                    )
                } else {
                    StatusLine::temporary(
                        format!("{accepted}; provider handles Sent copy"),
                        Duration::from_secs(5),
                    )
                };
            }
            _ => unreachable!("worker event routed to wrong handler"),
        }
    }
}
