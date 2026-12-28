//! Mail actions behavior.

use super::*;

impl AccountState {
    /// Change loaded flags without adjusting mailbox counts. Fresh pages,
    /// cached rows and ACKs can contain the pre-write flag again.
    pub(super) fn overlay_seen_flag(&mut self, id: &MessageId, seen: bool) -> isize {
        let index = self.messages.iter().position(|message| &message.id == id);
        self.overlay_seen_flag_at(id, seen, index)
    }

    pub(super) fn overlay_seen_flag_at(
        &mut self,
        id: &MessageId,
        seen: bool,
        index: Option<usize>,
    ) -> isize {
        let mut unread_delta = 0isize;
        if let Some(message) = index
            .and_then(|index| self.messages.get_mut(index))
            .filter(|message| &message.id == id)
        {
            let was_unread = message.unread();
            message.flags.set(MessageFlags::SEEN, seen);
            unread_delta = match (was_unread, message.unread()) {
                (true, false) => -1,
                (false, true) => 1,
                _ => 0,
            };
        }
        if self.native_view.is_some()
            && let Some(name) = self.current_mailbox.as_deref()
            && let Some(cached) = self.mailbox_cache.get_mut(name)
            && let Some(message) = cached
                .messages
                .iter_mut()
                .chain(&mut cached.thread_messages)
                .find(|m| &m.id == id)
        {
            message.flags.set(MessageFlags::SEEN, seen);
            if let Some(identity) = cached.identity.as_mut() {
                identity.invalidate_checkpoint();
            }
        }
        if unread_delta != 0
            && let Some(name) = self.current_mailbox.clone()
        {
            self.invalidate_sync_checkpoint(&name);
        }
        unread_delta
    }

    /// Only a newly accepted local preference owns the optimistic delta.
    /// Neither pagination nor reapplying an existing preference owns it.
    pub(super) fn apply_seen_flag(&mut self, id: &MessageId, seen: bool) {
        let unread_delta = self.overlay_seen_flag(id, seen);
        self.apply_seen_delta(unread_delta);
    }

    pub(super) fn apply_seen_flag_at(&mut self, id: &MessageId, seen: bool, index: usize) {
        let unread_delta = self.overlay_seen_flag_at(id, seen, Some(index));
        self.apply_seen_delta(unread_delta);
    }

    fn apply_seen_delta(&mut self, unread_delta: isize) {
        if unread_delta != 0
            && let Some(current) = self.current_mailbox.clone()
        {
            self.note_optimistic_counts(&current);
            if let Some(mailbox) = self
                .mailboxes
                .iter_mut()
                .find(|mailbox| mailbox.name == current && mailbox.counts_known)
            {
                mailbox.unread = mailbox
                    .unread
                    .saturating_add_signed(unread_delta)
                    .min(mailbox.total);
            }
        }
    }
}

impl AccountState {
    /// Commit before changing any visible state. If the journal cannot be
    /// written, the UI action must fail without removing cached mail.
    fn enqueue_mutation(&mut self, entry: cache::DeferredMutation) -> std::io::Result<()> {
        if !entry.has_valid_identity()
            || self.deferred_mutations.len() >= cache::MAX_DEFERRED_MUTATIONS
        {
            return Err(std::io::Error::other(
                "invalid mailbox generation or offline queue full",
            ));
        }
        if self.deferred_mutations.iter().any(|existing| {
            existing.mailbox == entry.mailbox
                && existing.ids.iter().any(|id| entry.ids.contains(id))
        }) {
            return Err(std::io::Error::other(
                "a mailbox change is already queued for this message",
            ));
        }
        let mut next = self.deferred_mutations.clone();
        let offline_key = (self.capabilities.is_none()
            || self.unverified_mailboxes.contains(&entry.mailbox))
        .then(|| mutation_notice_key(&entry));
        next.push(entry);
        let writer = self.cache_writer.as_ref().ok_or_else(|| {
            std::io::Error::other("offline mutation queue is unavailable for this account")
        })?;
        writer.save_mutations(&next)?;
        if let Some(key) = offline_key {
            self.offline_notice_mutations.insert(key);
        }
        self.deferred_mutations = next;
        Ok(())
    }

    /// Cancel only a never-submitted durable record. NeedsReview means a
    /// write may already have reached the server and must not be cancelled.
    pub(super) fn cancel_queued_mail_mutation(
        &mut self,
        source: &str,
        ids: &[MessageId],
        rows: &[(usize, MessageSummary)],
    ) -> Result<(), String> {
        let index = self
            .deferred_mutations
            .iter()
            .position(|entry| {
                entry.mailbox == source
                    && entry.ids.as_slice() == ids
                    && entry.state == cache::DeferredMutationState::Queued
            })
            .ok_or_else(|| "mail action already submitted or no longer queued".to_owned())?;
        if self.imap_uid_validity(source) != Some(self.deferred_mutations[index].validity) {
            return Err("mailbox identity changed; cannot cancel safely".into());
        }
        let mut next = self.deferred_mutations.clone();
        let entry = next.remove(index);
        self.cache_writer
            .as_ref()
            .ok_or_else(|| "offline journal unavailable".to_owned())?
            .save_mutations(&next)
            .map_err(|error| format!("cannot cancel queued action: {error}"))?;
        self.deferred_mutations = next;
        self.offline_notice_mutations
            .remove(&mutation_notice_key(&entry));
        self.invalidate_sync_checkpoint(source);
        self.queue_count_reconciliation(source);
        if let cache::DeferredMutationKind::Move { destination }
        | cache::DeferredMutationKind::Spam { destination, .. }
        | cache::DeferredMutationKind::Archive { destination }
        | cache::DeferredMutationKind::Unarchive { destination } = &entry.kind
        {
            self.queue_count_reconciliation(destination);
        }
        // Restore only rows we actually retained, and only in the same UID
        // generation. Reconcile server counts independently on reconnect.
        let current = self.current_mailbox.as_deref() == Some(source);
        if current {
            restore_cancelled_rows(&mut self.messages, rows);
            if let Some(cached) = self.mailbox_cache.get_mut(source) {
                restore_cancelled_rows(&mut cached.messages, rows);
            }
            self.page_request_id = None;
            self.page_inflight = None;
            if let Some(position) = self.messages.iter().position(|m| ids.contains(&m.id)) {
                self.message_index = position;
            }
            self.refresh_mail_undo_view();
            self.persist_current_cache();
        } else if let Some(cached) = self.mailbox_cache.get_mut(source) {
            restore_cancelled_rows(&mut cached.messages, rows);
        }
        // Only reverse deltas actually applied during this session. After a
        // restart, the cached count is a server snapshot, not a projection.
        if let Some(adjustment) = ids.first().and_then(|id| {
            self.mutation_count_adjustments
                .remove(&(source.to_owned(), id.clone()))
        }) {
            if self.count_baselines.contains_key(source)
                && let Some(folder) = self
                    .mailboxes
                    .iter_mut()
                    .find(|m| m.name == source && m.counts_known)
            {
                folder.total = folder.total.saturating_add(adjustment.source.0);
                folder.unread = folder
                    .unread
                    .saturating_add(adjustment.source.1)
                    .min(folder.total);
            }
            if let cache::DeferredMutationKind::Move { destination }
            | cache::DeferredMutationKind::Spam { destination, .. }
            | cache::DeferredMutationKind::Archive { destination }
            | cache::DeferredMutationKind::Unarchive { destination } = &entry.kind
                && self.count_baselines.contains_key(destination)
                && let Some(folder) = self
                    .mailboxes
                    .iter_mut()
                    .find(|m| m.name == *destination && m.counts_known)
            {
                folder.total = folder.total.saturating_sub(adjustment.destination.0);
                folder.unread = folder
                    .unread
                    .saturating_sub(adjustment.destination.1)
                    .min(folder.total);
            }
            self.persist_mailboxes();
        }
        if self.capabilities.is_some() {
            if current {
                let _ = self.request_mailbox_page(source.to_owned(), 0);
            } else {
                self.rewarm_mailbox(source);
            }
        }
        Ok(())
    }

    fn save_deferred_mutations(&self) -> std::io::Result<()> {
        self.cache_writer
            .as_ref()
            .ok_or_else(|| std::io::Error::other("offline journal is unavailable"))?
            .save_mutations(&self.deferred_mutations)
    }

    /// Hide locally queued moves/deletes on both cached restoration and a
    /// later server-page refresh, until we receive a definite IMAP ACK.
    pub(super) fn overlay_deferred_mutations(&mut self) {
        let Some(mailbox) = self.current_mailbox.as_deref() else {
            return;
        };
        let Some(validity) = self.imap_uid_validity(mailbox) else {
            return;
        };
        let hidden = self
            .deferred_mutations
            .iter()
            .filter(|entry| entry.mailbox == mailbox && entry.validity == validity)
            .filter(|entry| {
                !matches!(&entry.kind, cache::DeferredMutationKind::Unarchive { .. })
                    || !(mailbox.to_ascii_lowercase().starts_with("[gmail]/")
                        || mailbox.to_ascii_lowercase().starts_with("[googlemail]/"))
            })
            .flat_map(|entry| entry.ids.iter())
            .collect::<HashSet<_>>();
        if hidden.is_empty() {
            return;
        }
        self.messages
            .retain(|message| !hidden.contains(&message.id));
        for id in hidden {
            self.bodies.remove(id);
            self.pending_bodies.remove(id);
            self.pending_seen.remove(id);
        }
        self.message_index = self
            .message_index
            .min(self.messages.len().saturating_sub(1));
        self.keep_message_cursor_visible();
    }

    /// The IMAP backend SELECTs the named source and checks every embedded
    /// UIDVALIDITY *again*, immediately before executing each mutation. This
    /// permits replay for unopened mailboxes without trusting a cached UID.
    /// Persist NeedsReview before posting: a crash after SMTP-like ambiguous
    /// network success must not cause an unsafe automatic duplicate move.
    pub(super) fn pump_deferred_mutations(&mut self) {
        if self.capabilities.is_none() {
            return;
        }
        if !self.inflight_deferred_mutations.is_empty() {
            return;
        }
        let ready = self
            .deferred_mutations
            .iter()
            .filter(|entry| entry.state == cache::DeferredMutationState::Queued)
            .take(1)
            .cloned()
            .collect::<Vec<_>>();
        for entry in ready {
            if !entry.has_valid_identity() {
                continue;
            }
            if let Some(record) = self
                .deferred_mutations
                .iter_mut()
                .find(|record| record.mailbox == entry.mailbox && record.ids == entry.ids)
            {
                record.state = cache::DeferredMutationState::NeedsReview;
            } else {
                continue;
            }
            if self.save_deferred_mutations().is_err() {
                if let Some(record) = self
                    .deferred_mutations
                    .iter_mut()
                    .find(|record| record.mailbox == entry.mailbox && record.ids == entry.ids)
                {
                    record.state = cache::DeferredMutationState::Queued;
                }
                break;
            }
            let action = match &entry.kind {
                cache::DeferredMutationKind::Delete => ActionKind::DeleteMany {
                    mailbox: entry.mailbox.clone(),
                    ids: entry.ids.clone(),
                },
                cache::DeferredMutationKind::Move { destination } => ActionKind::MoveMany {
                    source: entry.mailbox.clone(),
                    destination: destination.clone(),
                    ids: entry.ids.clone(),
                },
                cache::DeferredMutationKind::Spam { destination, junk } => ActionKind::ReportSpam {
                    source: entry.mailbox.clone(),
                    destination: destination.clone(),
                    ids: entry.ids.clone(),
                    junk: *junk,
                },
                cache::DeferredMutationKind::Archive { destination } => ActionKind::ArchiveMany {
                    source: entry.mailbox.clone(),
                    destination: destination.clone(),
                    ids: entry.ids.clone(),
                },
                cache::DeferredMutationKind::Unarchive { destination } => {
                    ActionKind::UnarchiveMany {
                        source: entry.mailbox.clone(),
                        destination: destination.clone(),
                        ids: entry.ids.clone(),
                    }
                }
            };
            match self.worker.post(action) {
                Ok(request_id) => {
                    self.note_undo_submitted(&entry.mailbox, &entry.ids, request_id);
                    self.inflight_deferred_mutations.insert(request_id, entry);
                    self.pending_mutation_labels
                        .insert(request_id, "offline mailbox action synchronized");
                }
                Err(_) => {
                    if let Some(record) = self
                        .deferred_mutations
                        .iter_mut()
                        .find(|record| record.mailbox == entry.mailbox && record.ids == entry.ids)
                    {
                        record.state = cache::DeferredMutationState::Queued;
                    }
                    // Not submitted to a worker, so definitely safe to retry.
                    let _ = self.save_deferred_mutations();
                    break;
                }
            }
        }
    }

    pub(super) fn finish_deferred_mutation(&mut self, request_id: u64, succeeded: bool) -> bool {
        let Some(entry) = self.inflight_deferred_mutations.remove(&request_id) else {
            return false;
        };
        if let Some(id) = entry.ids.first() {
            self.mutation_count_adjustments
                .remove(&(entry.mailbox.clone(), id.clone()));
        }
        self.queue_count_reconciliation(&entry.mailbox);
        if succeeded {
            self.offline_notice_mutations
                .remove(&mutation_notice_key(&entry));
            self.deferred_mutations
                .retain(|record| !(record.mailbox == entry.mailbox && record.ids == entry.ids));
            let destination = match &entry.kind {
                cache::DeferredMutationKind::Delete => None,
                cache::DeferredMutationKind::Move { destination }
                | cache::DeferredMutationKind::Spam { destination, .. }
                | cache::DeferredMutationKind::Archive { destination }
                | cache::DeferredMutationKind::Unarchive { destination } => {
                    Some(destination.as_str())
                }
            };
            if let Some(destination) = destination {
                self.invalidate_remote_folder(destination);
            }
            self.checkpoint_completed_mutations();
        }
        // On failure NeedsReview was already persisted before submission.
        // Failure may be a timeout after a successful COPY; never retry it.
        true
    }

    // Retry only the current local queue snapshot. Completed entries were
    // removed after the server ACK and are never reinserted or posted again.
    pub(super) fn checkpoint_completed_mutations(&mut self) {
        self.mutation_checkpoint_error = self
            .save_deferred_mutations()
            .err()
            .map(|error| error.to_string());
    }
}

impl App {
    pub(super) fn toggle_seen(&mut self) {
        // Reader actions still apply to the open message, not background
        // mailbox marks or the reader's text selection.
        let Some(account) = self.account() else {
            return;
        };
        let has_selection =
            !self.message_open && (self.visual_anchor.is_some() || !self.message_marked.is_empty());
        let ids = if !has_selection {
            account
                .selected_message()
                .map(|message| vec![message.id.clone()])
                .unwrap_or_default()
        } else {
            self.selected_message_ids()
        };
        if ids.is_empty() {
            return;
        }
        let selected: HashSet<&MessageId> = ids.iter().collect();
        // A mixed selection becomes uniformly read, rather than inverting
        // each flag independently. If all are read, mark them all unread.
        let seen = account
            .messages
            .iter()
            .any(|message| selected.contains(&message.id) && message.unread());
        let changes = account
            .messages
            .iter()
            .filter(|message| selected.contains(&message.id) && message.unread() == seen)
            .map(|message| message.id.clone())
            .collect::<Vec<_>>();
        let count = ids.len();
        let Some(account) = self.account_mut() else {
            return;
        };
        if !account.can_remember_seen(changes.len()) {
            self.status = StatusLine::error("undo history busy or selection exceeds 512 messages");
            return;
        }
        let failed = account.request_seen_many(changes.iter().cloned(), seen);
        let undo_ids = changes
            .into_iter()
            .filter(|id| !failed.contains(id))
            .collect::<Vec<_>>();
        account.remember_seen(undo_ids, !seen);
        if !self.message_open {
            self.visual_anchor = None;
            self.message_marked.clear();
            // Keep only unsubmitted messages marked so retrying m still
            // requests the same state, even after a partially queued action.
            if has_selection {
                self.message_marked.extend(failed.iter().cloned());
            }
        }
        let state = if seen { "read" } else { "unread" };
        self.status = if failed.is_empty() {
            StatusLine::temporary(
                format!("Marked {count} message(s) {state}"),
                Duration::from_secs(2),
            )
        } else {
            StatusLine::error(format!(
                "Could not queue {} of {count} message(s) as {state}; retry later",
                failed.len()
            ))
        };
    }

    /// Space toggles the current message, then advances one visible row
    /// (without wrapping past the last message). In visual mode it toggles
    /// the whole range as a set and exits visual mode without moving.
    pub(super) fn toggle_message_mark(&mut self) {
        let visual_range = self.visual_range();
        let Some(account) = self.account() else {
            return;
        };
        let ids = if let Some((first, last)) = visual_range {
            account.visible_message_indices()[first..=last]
                .iter()
                .map(|&index| account.messages[index].id.clone())
                .collect::<Vec<_>>()
        } else {
            account
                .selected_message()
                .map(|m| vec![m.id.clone()])
                .unwrap_or_default()
        };
        if ids.is_empty() {
            return;
        }
        toggle_message_marks(&mut self.message_marked, &ids);
        self.visual_anchor = None;
        if visual_range.is_none() {
            // Reuse normal navigation for filtered order, viewport scroll,
            // preview updates, and pagination/prefetch near the list end.
            self.move_selection(1);
        }
    }

    pub(super) fn toggle_visual(&mut self) {
        if self.focus == Focus::Preview && self.message_open {
            if self.reader_line_count == 0 {
                return;
            }
            self.reader_navigation
                .toggle_visual(false, self.reader_line_count);
            self.reader_pending_inner_object = false;
            return;
        }

        if self.message_open
            || self
                .account()
                .is_none_or(|account| account.messages.is_empty())
        {
            return;
        }
        self.visual_anchor = if self.visual_anchor.is_some() {
            None
        } else {
            self.account().map(|account| account.message_index)
        };
    }

    pub(super) fn toggle_reader_linewise_visual(&mut self) {
        if self.focus != Focus::Preview || !self.message_open || self.reader_line_count == 0 {
            return;
        }

        self.reader_navigation
            .toggle_visual(true, self.reader_line_count);
        self.reader_pending_inner_object = false;
    }

    #[must_use]
    pub fn reader_visual_range(&self) -> Option<ReaderSelection> {
        self.reader_navigation.visual_range()
    }

    #[must_use]
    pub fn visual_range(&self) -> Option<(usize, usize)> {
        let anchor_index = self.visual_anchor?;
        let account = self.account()?;
        let visible = account.visible_message_indices();
        let anchor = visible.iter().position(|index| *index == anchor_index)?;
        let current = visible
            .iter()
            .position(|index| *index == account.message_index)?;
        Some(if anchor <= current {
            (anchor, current)
        } else {
            (current, anchor)
        })
    }

    #[must_use]
    pub fn message_is_visual_selected(&self, index: usize) -> bool {
        let Some((start, end)) = self.visual_range() else {
            return false;
        };
        let Some(account) = self.account() else {
            return false;
        };
        account
            .visible_message_indices()
            .iter()
            .position(|candidate| *candidate == index)
            .is_some_and(|position| (start..=end).contains(&position))
    }

    pub(super) fn selected_message_ids(&self) -> Vec<MessageId> {
        let Some(account) = self.account() else {
            return Vec::new();
        };
        let visible_indices = account.visible_message_indices();
        let visible = visible_indices
            .iter()
            .map(|&index| account.messages[index].id.clone())
            .collect::<Vec<_>>();
        let hidden = account.hidden_mail_ids();
        let all = account
            .messages
            .iter()
            .filter(|message| !hidden.contains(&message.id))
            .map(|m| m.id.clone())
            .collect::<Vec<_>>();
        let selected = visible_indices
            .iter()
            .position(|&index| index == account.message_index)
            .unwrap_or(0);
        let anchor = self.visual_anchor.and_then(|index| {
            visible_indices
                .iter()
                .position(|&candidate| candidate == index)
        });
        crate::app::vim::selected(&visible, &all, selected, anchor, &self.message_marked)
    }

    /// Snapshot visible names for confirmation. The preview must match the
    /// identities that will be sent to the worker even if the list changes.
    pub(super) fn message_review_items(&self, ids: &[MessageId]) -> Vec<MailReviewItem> {
        let Some(account) = self.account() else {
            return Vec::new();
        };
        // Build one lookup instead of scanning a large mailbox for every mark.
        let by_id: HashMap<&MessageId, &MessageSummary> = account
            .messages
            .iter()
            .map(|message| (&message.id, message))
            .collect();
        ids.iter()
            .map(|id| {
                by_id.get(id).map_or_else(
                    || MailReviewItem {
                        subject: "(message no longer loaded)".to_owned(),
                        from_address: String::new(),
                    },
                    |message| MailReviewItem {
                        subject: if message.subject.trim().is_empty() {
                            "(no subject)".to_owned()
                        } else {
                            message.subject.clone()
                        },
                        from_address: message.from_address.clone(),
                    },
                )
            })
            .collect()
    }

    pub(super) fn delete_selected(&mut self) {
        let ids = self.selected_message_ids();
        if ids.is_empty() {
            return;
        }
        let items = self.message_review_items(&ids);
        let Some(account) = self.account() else {
            return;
        };
        let Some(source) = account.current_mailbox.clone() else {
            return;
        };
        let current_role = account
            .mailboxes
            .iter()
            .find(|mailbox| mailbox.name == source)
            .map(|mailbox| mailbox.role.clone());
        let count = ids.len();

        if current_role == Some(MailboxRole::Trash) {
            self.confirmation = Some(MutationConfirmation {
                prompt: format!(
                    "Permanently delete {count} message{}?",
                    if count == 1 { "" } else { "s" }
                ),
                items,
                review: ReviewScroll::default(),
                source,
                ids,
                kind: MutationKind::Delete,
            });
            return;
        }

        if let Some(trash) = account
            .mailboxes
            .iter()
            .find(|mailbox| mailbox.role == MailboxRole::Trash)
            .map(|mailbox| mailbox.name.clone())
        {
            self.confirmation = Some(MutationConfirmation {
                prompt: format!(
                    "Move {count} message{} to Trash?",
                    if count == 1 { "" } else { "s" }
                ),
                items,
                review: ReviewScroll::default(),
                source,
                ids,
                kind: MutationKind::Move { destination: trash },
            });
        } else {
            self.confirmation = Some(MutationConfirmation {
                prompt: format!(
                    "Delete {count} message{}? This server has no Trash mailbox.",
                    if count == 1 { "" } else { "s" }
                ),
                items,
                review: ReviewScroll::default(),
                source,
                ids,
                kind: MutationKind::Delete,
            });
        }
    }

    pub(super) fn delete_selected_immediate(&mut self) {
        let ids = self.selected_message_ids();
        if ids.is_empty() {
            return;
        }
        let Some(account) = self.account() else {
            return;
        };
        let Some(source) = account.current_mailbox.clone() else {
            return;
        };
        let current_role = account
            .mailboxes
            .iter()
            .find(|mailbox| mailbox.name == source)
            .map(|mailbox| mailbox.role.clone());
        let kind = if current_role == Some(MailboxRole::Trash) {
            MutationKind::Delete
        } else if let Some(trash) = account
            .mailboxes
            .iter()
            .find(|mailbox| mailbox.role == MailboxRole::Trash)
            .map(|mailbox| mailbox.name.clone())
        {
            MutationKind::Move { destination: trash }
        } else {
            MutationKind::Delete
        };
        self.start_mutation(source, ids, kind);
    }

    /// Report spam/not spam and move the selected messages to the corresponding folder.
    /// Use discovered mailbox roles rather than guessing Gmail or Outlook paths.
    pub(super) fn toggle_spam_selected(&mut self) {
        let ids = self.selected_message_ids();
        if ids.is_empty() {
            return;
        }
        let Some(account) = self.account() else {
            return;
        };
        let Some(source) = account.current_mailbox.clone() else {
            return;
        };
        let in_junk = account
            .mailboxes
            .iter()
            .any(|mailbox| mailbox.name == source && mailbox.role == MailboxRole::Junk);
        let target_role = if in_junk {
            MailboxRole::Inbox
        } else {
            MailboxRole::Junk
        };
        let destination = account
            .mailboxes
            .iter()
            .find(|mailbox| mailbox.role == target_role && mailbox.name != source)
            .map(|mailbox| mailbox.name.clone());
        let Some(destination) = destination else {
            self.status = StatusLine::error(if in_junk {
                "cannot mark as not spam: no Inbox mailbox found"
            } else {
                "cannot mark as spam: no Junk/Spam mailbox found"
            });
            return;
        };
        self.start_mutation(source, ids, MutationKind::Spam { destination, junk: !in_junk });
    }

    pub(super) fn archive_selected(&mut self) {
        let ids = self.selected_message_ids();
        if ids.is_empty() {
            return;
        }
        let Some(account) = self.account() else {
            return;
        };
        let Some(source) = account.current_mailbox.clone() else {
            return;
        };
        if account
            .mailboxes
            .iter()
            .any(|mailbox| mailbox.name == source && mailbox.role == MailboxRole::Archive)
        {
            self.status = StatusLine::temporary(
                "message is already in Archive / All Mail",
                Duration::from_secs(2),
            );
            return;
        }
        let destination = account
            .mailboxes
            .iter()
            .find(|mailbox| mailbox.role == MailboxRole::Archive && mailbox.name != source)
            .map(|mailbox| mailbox.name.clone());
        let Some(destination) = destination else {
            self.status = StatusLine::temporary(
                "this account has no advertised Archive/All Mail mailbox",
                Duration::from_secs(3),
            );
            return;
        };
        // Gmail All Mail is virtual. The IMAP UID delete/expunge used to
        // remove INBOX membership depends on the account's deletion settings,
        // so require explicit confirmation instead of hiding the risk.
        if source.eq_ignore_ascii_case("INBOX")
            && (destination.to_ascii_lowercase().starts_with("[gmail]/")
                || destination
                    .to_ascii_lowercase()
                    .starts_with("[googlemail]/"))
        {
            let items = self.message_review_items(&ids);
            self.confirmation = Some(MutationConfirmation {
                items,
                review: ReviewScroll::default(),
                prompt: format!(
                    "Archive {} email{}?",
                    ids.len(),
                    if ids.len() == 1 { "" } else { "s" }
                ),
                source,
                ids,
                kind: MutationKind::Archive { destination },
            });
        } else {
            self.start_mutation(source, ids, MutationKind::Archive { destination });
        }
    }

    pub(super) fn handle_remove_account_confirmation_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                let Some(name) = self.remove_account_confirmation.take() else {
                    return;
                };
                match crate::setup::remove_account(&self.setup_config_path, &name) {
                    Ok(account) => {
                        self.pending_account_cleanup.push(account);
                        self.status = StatusLine::info(format!(
                            "Removing {name:?} and its local data; server mail untouched"
                        ));
                        self.setup_reload_requested = true;
                    }
                    Err(error) => {
                        self.status =
                            StatusLine::error(format!("Cannot remove account: {error:#}"));
                    }
                }
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                self.remove_account_confirmation = None;
                self.status =
                    StatusLine::temporary("account removal cancelled", Duration::from_secs(2));
            }
            _ => {}
        }
    }

    pub(super) fn handle_detach_confirmation_key(&mut self, key: KeyEvent) {
        let Some(review) = self.detach_confirmation.as_mut() else {
            return;
        };
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('j') => review.review.queue(review.paths.len(), SMOOTH_SCROLL_ROWS),
                KeyCode::Char('k') => review.review.queue(review.paths.len(), -SMOOTH_SCROLL_ROWS),
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => review.review.queue(review.paths.len(), 1),
            KeyCode::Char('k') | KeyCode::Up => review.review.queue(review.paths.len(), -1),
            KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                self.detach_confirmation = None;
            }
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                let Some(confirmation) = self.detach_confirmation.take() else {
                    return;
                };
                let paths: HashSet<PathBuf> = confirmation.paths.into_iter().collect();
                if let Some(composer) = self.composer.as_mut() {
                    // Use the existing detach operation so its undo stack
                    // continues to work for multi-selection as well.
                    let names = composer.attachment_paths.clone();
                    let original_selected = composer.attachment_manager_selected;
                    for index in (0..names.len()).rev() {
                        if paths.contains(&names[index]) {
                            composer.attachment_manager_selected = index;
                            let _ = composer.remove_managed_attachment();
                        }
                    }
                    composer.attachment_manager_visual_anchor = None;
                    composer.attachment_manager_marked.clear();
                    composer.attachment_manager_selected =
                        original_selected.min(composer.attachment_count().saturating_sub(1));
                    if let Some(picker) = composer.file_picker.as_mut() {
                        picker.visual_anchor = None;
                    }
                }
                self.status = StatusLine::temporary(
                    format!("detached {} file(s)", paths.len()),
                    Duration::from_secs(2),
                );
            }
            _ => {}
        }
    }

    pub(super) fn handle_confirmation_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if let Some(confirmation) = self.confirmation.as_mut() {
                match key.code {
                    KeyCode::Char('j') => confirmation
                        .review
                        .queue(confirmation.items.len(), SMOOTH_SCROLL_ROWS),
                    KeyCode::Char('k') => confirmation
                        .review
                        .queue(confirmation.items.len(), -SMOOTH_SCROLL_ROWS),
                    _ => {}
                }
            }
            return;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if let Some(confirmation) = self.confirmation.as_mut() {
                    confirmation.review.queue(confirmation.items.len(), 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if let Some(confirmation) = self.confirmation.as_mut() {
                    confirmation.review.queue(confirmation.items.len(), -1);
                }
            }
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                let Some(confirmation) = self.confirmation.take() else {
                    return;
                };
                self.start_mutation(confirmation.source, confirmation.ids, confirmation.kind);
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('d') => {
                let cancelled_archive = self
                    .confirmation
                    .as_ref()
                    .is_some_and(MutationConfirmation::is_archive);
                self.confirmation = None;
                self.status = StatusLine::temporary(
                    if cancelled_archive {
                        "archive cancelled"
                    } else {
                        "delete cancelled"
                    },
                    Duration::from_secs(2),
                );
            }
            _ => {}
        }
    }
}

impl AccountState {
    pub(super) fn commit_mail_mutation(
        &mut self,
        source: &str,
        ids: &[MessageId],
        kind: &MutationKind,
    ) -> Result<&'static str, String> {
        let is_unverified = self.unverified_mailboxes.contains(source);
        let validity = self
            .cache_writer
            .as_ref()
            .and_then(|_| self.imap_uid_validity(source));
        if let Some(validity) = validity {
            let journal_kind = match kind {
                MutationKind::Delete => cache::DeferredMutationKind::Delete,
                MutationKind::Move { destination } => cache::DeferredMutationKind::Move {
                    destination: destination.clone(),
                },
                MutationKind::Spam { destination, junk } => cache::DeferredMutationKind::Spam {
                    destination: destination.clone(),
                    junk: *junk,
                },
                MutationKind::Archive { destination } => cache::DeferredMutationKind::Archive {
                    destination: destination.clone(),
                },
            };
            let entry = cache::DeferredMutation {
                mailbox: source.to_owned(),
                validity,
                ids: ids.to_vec(),
                kind: journal_kind,
                state: cache::DeferredMutationState::Queued,
            };
            self.enqueue_mutation(entry)
                .map_err(|error| format!("mailbox change not queued: {error}"))?;
            let adjustment = self.adjust_mutation_counts(source, ids, kind);
            if let Some(id) = ids.first() {
                self.mutation_count_adjustments
                    .insert((source.to_owned(), id.clone()), adjustment);
            }
            self.remove_messages_locally(source, ids, kind);
            self.pump_deferred_mutations();
            return Ok(if is_unverified {
                "mailbox action saved offline"
            } else {
                "mailbox action syncing"
            });
        }
        if is_unverified || self.capabilities.is_none() {
            return Err("offline action requires a cached IMAP UIDVALIDITY".into());
        }
        let (action, label, destination) = match kind {
            MutationKind::Delete => (
                ActionKind::DeleteMany {
                    mailbox: source.to_owned(),
                    ids: ids.to_vec(),
                },
                "message(s) permanently deleted",
                None,
            ),
            MutationKind::Move { destination } => (
                ActionKind::MoveMany {
                    source: source.to_owned(),
                    destination: destination.clone(),
                    ids: ids.to_vec(),
                },
                "message(s) moved",
                Some(destination.clone()),
            ),
            MutationKind::Spam { destination, junk } => (
                ActionKind::ReportSpam {
                    source: source.to_owned(),
                    destination: destination.clone(),
                    ids: ids.to_vec(),
                    junk: *junk,
                },
                if *junk { "message(s) moved to Junk" } else { "message(s) moved to Inbox" },
                Some(destination.clone()),
            ),
            MutationKind::Archive { destination } => (
                ActionKind::ArchiveMany {
                    source: source.to_owned(),
                    destination: destination.clone(),
                    ids: ids.to_vec(),
                },
                "message(s) archived",
                Some(destination.clone()),
            ),
        };
        let request = self
            .worker
            .post(action)
            .map_err(|_| "mail worker queue is busy; action not started".to_owned())?;
        self.pending_mutation_labels.insert(request, label);
        self.note_undo_submitted(source, ids, request);
        if let Some(destination) = destination {
            self.pending_destination_refresh
                .insert(request, destination);
        }
        self.adjust_mutation_counts(source, ids, kind);
        self.remove_messages_locally(source, ids, kind);
        Ok("mailbox action syncing")
    }

    fn adjust_mutation_counts(
        &mut self,
        source: &str,
        ids: &[MessageId],
        kind: &MutationKind,
    ) -> MutationCountAdjustment {
        let (total, unread) = self.staged_mutation_counts(source, ids);
        let mut adjustment = MutationCountAdjustment::default();
        self.queue_count_reconciliation(source);
        if total != 0 {
            self.note_optimistic_counts(source);
            if let Some(folder) = self
                .mailboxes
                .iter_mut()
                .find(|m| m.name == source && m.counts_known)
            {
                let old = (folder.total, folder.unread);
                folder.total = folder.total.saturating_sub(total);
                folder.unread = folder.unread.saturating_sub(unread).min(folder.total);
                adjustment.source = (old.0 - folder.total, old.1 - folder.unread);
            }
        }
        if let MutationKind::Move { destination } | MutationKind::Spam { destination, .. } | MutationKind::Archive { destination } = kind {
            self.queue_count_reconciliation(destination);
            // A label-based destination may already contain these messages.
            // Wait for the server rather than increasing its count twice.
            let lower = destination.to_ascii_lowercase();
            let label_based =
                self.jmap || lower.starts_with("[gmail]/") || lower.starts_with("[googlemail]/");
            if total != 0 && !label_based && destination != source {
                self.note_optimistic_counts(destination);
                if let Some(folder) = self
                    .mailboxes
                    .iter_mut()
                    .find(|m| m.name == *destination && m.counts_known)
                {
                    let old = (folder.total, folder.unread);
                    folder.total = folder.total.saturating_add(total);
                    folder.unread = folder.unread.saturating_add(unread).min(folder.total);
                    adjustment.destination =
                        (folder.total - old.0, folder.unread.saturating_sub(old.1));
                }
            }
        }
        self.persist_mailboxes();
        adjustment
    }

    pub(super) fn remove_messages_locally(
        &mut self,
        source: &str,
        ids: &[MessageId],
        kind: &MutationKind,
    ) {
        let account = self;
        if account.current_mailbox.as_deref() != Some(source) {
            account.invalidate_remote_folder(source);
            if let MutationKind::Move { destination } | MutationKind::Spam { destination, .. } | MutationKind::Archive { destination } = kind
            {
                account.invalidate_remote_folder(destination);
            }
            return;
        }
        let selected_ids: HashSet<&MessageId> = ids.iter().collect();
        if !account
            .messages
            .iter()
            .any(|message| selected_ids.contains(&message.id))
        {
            return;
        }
        account.invalidate_sync_checkpoint(source);
        // A response issued before this mutation could resurrect a removed row.
        account.inline_thread_requests.clear();
        // Native views keep a separate canonical snapshot. A move/delete
        // must not resurrect its row when Esc or a disconnect restores it.
        if account.native_view.is_some()
            && let Some(cached) = account.mailbox_cache.get_mut(source)
        {
            let before = cached.messages.len();
            cached
                .messages
                .retain(|message| !selected_ids.contains(&message.id));
            cached
                .thread_messages
                .retain(|message| !selected_ids.contains(&message.id));
            for id in ids {
                cached.bodies.remove(id);
            }
            if before != cached.messages.len() {
                cached.next_page_offset = cached
                    .next_page_offset
                    .saturating_sub(before - cached.messages.len());
                cached.message_index = cached
                    .message_index
                    .min(cached.messages.len().saturating_sub(1));
                if let Some(identity) = cached.identity.as_mut() {
                    identity.invalidate_checkpoint();
                }
            }
        }
        account
            .messages
            .retain(|message| !selected_ids.contains(&message.id));
        for id in ids {
            account.inline_thread_extra.remove(id);
            account.expanded_threads.remove(id);
            account.bodies.remove(id);
            account.pending_bodies.remove(id);
            account.pending_seen.remove(id);
        }
        account.message_index = account
            .message_index
            .min(account.messages.len().saturating_sub(1));
        account.normalize_search_selection();

        if let MutationKind::Move { destination } | MutationKind::Spam { destination, .. } | MutationKind::Archive { destination } = kind {
            // A destination cache cannot know the destination UIDs yet.
            if !account.unverified_mailboxes.contains(source) {
                account.forget_cached_folder(destination);
            }
        }
        account.normalize_search_selection();
        account.persist_current_cache();
    }
}

fn restore_cancelled_rows(messages: &mut Vec<MessageSummary>, rows: &[(usize, MessageSummary)]) {
    for (position, row) in rows {
        if !messages.iter().any(|message| message.id == row.id) {
            messages.insert((*position).min(messages.len()), row.clone());
        }
    }
}
