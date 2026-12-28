//! Owns the account-level STATUS request lifecycle.
//!
//! Initial mailbox counts, periodic Inbox polling, and IMAP IDLE wakeups all
//! share one bounded queue and exactly one correlated in-flight request.  This
//! is deliberately separate from interactive mailbox and MIME-body fetching.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusReason {
    /// Initial counts are not proof that a message arrived during this session.
    Initial,
    /// Revalidate a displayed cached count without treating it as a new-mail baseline.
    Reconcile,
    /// An IDLE wakeup or a periodic poll may report a new message.
    Refresh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StatusRequest {
    pub(super) name: String,
    pub(super) reason: StatusReason,
}

#[derive(Debug)]
struct StatusInFlight {
    request_id: u64,
    request: StatusRequest,
    invalidated: bool,
}

/// At most one queued request per mailbox, regardless of the number of IDLE
/// notifications. The worker has its own small bounded channel; this queue
/// must never grow with the number of notifications received.
#[derive(Debug, Default)]
pub(super) struct MailboxStatusQueue {
    pending: VecDeque<StatusRequest>,
    in_flight: Option<StatusInFlight>,
}

impl MailboxStatusQueue {
    fn enqueue(&mut self, name: String, reason: StatusReason) {
        if (reason != StatusReason::Refresh
            && self
                .pending
                .iter()
                .any(|request| request.name == name && request.reason == reason))
            || self
                .pending
                .front()
                .is_some_and(|request| request.name == name && request.reason == reason)
        {
            return;
        }
        let existing = self
            .pending
            .iter()
            .position(|request| request.name == name)
            .and_then(|index| self.pending.remove(index));
        // A pending reconciliation must establish a server baseline before
        // an IDLE/poll can infer new mail from the last known count.
        let reason = match (existing.map(|request| request.reason), reason) {
            (Some(StatusReason::Reconcile), _) | (_, StatusReason::Reconcile) => {
                StatusReason::Reconcile
            }
            (Some(StatusReason::Refresh), _) => StatusReason::Refresh,
            (_, reason) => reason,
        };
        let request = StatusRequest { name, reason };
        if reason == StatusReason::Refresh {
            self.pending.push_front(request);
        } else {
            self.pending.push_back(request);
        }
    }

    fn reprioritize(&mut self, name: &str) {
        if let Some(index) = self.pending.iter().position(|request| request.name == name)
            && let Some(request) = self.pending.remove(index)
        {
            self.pending.push_front(request);
        }
    }

    fn retain_mailboxes(&mut self, mailboxes: &[Mailbox]) {
        self.pending.retain(|request| {
            mailboxes.iter().any(|mailbox| {
                mailbox.name == request.name
                    && (request.reason != StatusReason::Initial || !mailbox.counts_known)
            })
        });
    }

    fn pop_ready(&mut self, mailboxes: &[Mailbox]) -> Option<StatusRequest> {
        while let Some(request) = self.pending.pop_front() {
            if mailboxes.iter().any(|mailbox| {
                mailbox.name == request.name
                    && (request.reason != StatusReason::Initial || !mailbox.counts_known)
            }) {
                return Some(request);
            }
        }
        None
    }

    pub(super) fn start(&mut self, request_id: u64, request: StatusRequest) {
        debug_assert!(self.in_flight.is_none());
        self.in_flight = Some(StatusInFlight {
            request_id,
            request,
            invalidated: false,
        });
    }

    /// STATUS runs on a different session than writes. A request already
    /// posted when a local count changes cannot establish a new baseline.
    pub(super) fn invalidate(&mut self, name: &str) {
        if let Some(in_flight) = self.in_flight.as_mut()
            && in_flight.request.name == name
        {
            in_flight.invalidated = true;
        }
    }

    pub(super) fn invalidated(&self, request_id: u64) -> bool {
        self.in_flight
            .as_ref()
            .is_some_and(|request| request.request_id == request_id && request.invalidated)
    }

    /// Stale completions from another request must not clear the live request.
    pub(super) fn finish(&mut self, request_id: u64) -> Option<StatusRequest> {
        if self.in_flight.as_ref()?.request_id != request_id {
            return None;
        }
        self.in_flight.take().map(|in_flight| in_flight.request)
    }

    /// A background STATUS request may never finish when its connection dies.
    /// Clear only that request's correlation, and retry it after reconnection.
    /// Late replies must not be applied to the new connection's counts.
    pub(super) fn reset_connection(&mut self) {
        if let Some(in_flight) = self.in_flight.take() {
            let reason = if in_flight.request.reason == StatusReason::Reconcile {
                StatusReason::Reconcile
            } else {
                StatusReason::Refresh
            };
            self.enqueue(in_flight.request.name, reason);
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.in_flight.is_some()
    }
}

/// Counts used for notifications must come from live server observations,
/// not cached/optimistic UI totals. Keep only one Inbox baseline per account.
#[derive(Debug, Default)]
pub(super) struct InboxNotifications {
    baseline: Option<InboxObservation>,
    checkpoint: Option<crate::backend::InboxCheckpoint>,
    pending: VecDeque<(u64, i64)>,
    previewed: VecDeque<MessageId>,
}

#[derive(Debug)]
struct InboxObservation {
    name: String,
    total: usize,
    at: i64,
    request_id: u64,
}

impl InboxNotifications {
    /// Returns the count-only fallback and live observation timestamps.
    /// The first live observation and reconciliation never announce arrivals.
    pub(super) fn observe(
        &mut self,
        name: &str,
        total: usize,
        from_poll: bool,
        at: i64,
        request_id: u64,
    ) -> Option<(usize, i64, i64)> {
        if self
            .baseline
            .as_ref()
            .is_some_and(|old| request_id <= old.request_id)
        {
            return None;
        }
        let old = self.baseline.replace(InboxObservation {
            name: name.to_owned(),
            total,
            at,
            request_id,
        })?;
        let count = inbox_new_mail_count(from_poll, old.name == name, old.total, total);
        (count > 0).then_some((count, old.at, at))
    }

    pub(super) fn checkpoint_for(&self, name: &str) -> Option<crate::backend::InboxCheckpoint> {
        self.baseline.as_ref().filter(|old| old.name == name)?;
        self.checkpoint.clone()
    }

    pub(super) fn needs_baseline(&self, name: &str) -> bool {
        self.baseline.as_ref().is_none_or(|old| old.name != name)
    }

    pub(super) fn observe_check(
        &mut self,
        name: &str,
        total: usize,
        from_poll: bool,
        at: i64,
        request_id: u64,
        check: Option<crate::backend::InboxCheck>,
    ) -> Option<(usize, Option<MessageId>, i64)> {
        if self
            .baseline
            .as_ref()
            .is_some_and(|old| request_id <= old.request_id)
        {
            return None;
        }
        let had_checkpoint = self.checkpoint_for(name).is_some();
        let legacy = self.observe(name, total, from_poll, at, request_id);
        let Some(check) = check else {
            self.checkpoint = None;
            return if had_checkpoint {
                None
            } else {
                legacy.map(|(count, _, through)| (count, None, through))
            };
        };
        // If identity support is unavailable, generic count alerts remain
        // possible only between two count-only observations. Never infer
        // a subject from a count. Switching generations silently rebaselines.
        let has_checkpoint = check.checkpoint.is_some();
        self.checkpoint = check.checkpoint;
        if from_poll && had_checkpoint && has_checkpoint && check.count > 0 {
            return Some((check.count, check.candidate, at));
        }
        if !had_checkpoint && !has_checkpoint {
            return legacy.map(|(count, _, through)| (count, None, through));
        }
        None
    }

    pub(super) fn clear_pending(&mut self) {
        self.pending.clear();
    }

    pub(super) fn reset(&mut self) {
        self.baseline = None;
        self.checkpoint = None;
        self.clear_pending();
        self.previewed.clear();
    }

    fn start_preview(&mut self, request_id: u64, at: i64) {
        self.pending.push_back((request_id, at));
        // A stalled worker must not accumulate unbounded preview requests.
        while self.pending.len() > 16 {
            self.pending.pop_front();
        }
    }

    pub(super) fn finish_preview(&mut self, request_id: u64, now: i64) -> bool {
        let Some(index) = self.pending.iter().position(|(id, _)| *id == request_id) else {
            return false;
        };
        let (_, at) = self.pending.remove(index).expect("located pending preview");
        // Discard responses that were delayed behind other work or a clock jump.
        (0..=60).contains(&now.saturating_sub(at))
    }

    pub(super) fn first_preview(&mut self, id: MessageId) -> bool {
        if self.previewed.contains(&id) {
            return false;
        }
        self.previewed.push_back(id);
        while self.previewed.len() > 32 {
            self.previewed.pop_front();
        }
        true
    }
}

impl AccountState {
    /// Only a verified arrival may cause a MIME fetch. A generic count
    /// notice is sufficient when the backend cannot establish an identity.
    pub(super) fn queue_new_mail_preview(
        &mut self,
        mailbox: String,
        count: usize,
        candidate: Option<MessageId>,
        at: i64,
    ) -> Option<NewMailNotice> {
        if let Some(id) = candidate
            && let Ok(request_id) =
                self.worker
                    .post(ActionKind::NewMailPreview { mailbox, count, id })
        {
            self.inbox_notifications.start_preview(request_id, at);
            return None;
        }
        Some(NewMailNotice {
            account: self.name.clone(),
            count,
            sender: String::new(),
            subject: String::new(),
            excerpt: String::new(),
        })
    }

    /// A discovery response owns names, roles and ordering. IMAP LIST has no
    /// counts; keep the last known values while scheduling STATUS separately.
    /// Protocols supplying authoritative counts (e.g. JMAP) need no count fanout.
    pub(super) fn reconcile_mailbox_list(&mut self, mut discovered: Vec<Mailbox>) {
        self.count_baselines
            .retain(|name, _| discovered.iter().any(|mailbox| &mailbox.name == name));
        self.status_requests.pending.retain(|request| {
            discovered.iter().any(|mailbox| {
                mailbox.name == request.name
                    && (!mailbox.counts_known
                        || request.reason == StatusReason::Refresh
                        || self.count_baselines.contains_key(&mailbox.name))
            })
        });
        let previous: HashMap<_, _> = self
            .mailboxes
            .iter()
            .filter(|mailbox| mailbox.counts_known)
            .map(|mailbox| (mailbox.name.as_str(), (mailbox.total, mailbox.unread)))
            .collect();
        for mailbox in &mut discovered {
            // A LIST/JMAP snapshot may have been issued before a local write.
            // Keep the optimistic display until a correlated STATUS replaces it.
            let dirty = self.count_baselines.contains_key(&mailbox.name);
            if mailbox.counts_known && !dirty {
                continue;
            }
            if let Some(&(total, unread)) = previous.get(mailbox.name.as_str()) {
                mailbox.total = total;
                mailbox.unread = unread;
                mailbox.counts_known = true;
            }
            let reason = if mailbox.counts_known {
                StatusReason::Reconcile
            } else {
                StatusReason::Initial
            };
            self.status_requests.enqueue(mailbox.name.clone(), reason);
        }
        let changed = discovered
            .iter()
            .filter(|mailbox| {
                mailbox.counts_known
                    && previous
                        .get(mailbox.name.as_str())
                        .is_some_and(|counts| *counts != (mailbox.total, mailbox.unread))
                    && self.mailbox_cache.contains_key(&mailbox.name)
            })
            .map(|mailbox| mailbox.name.clone())
            .collect::<Vec<_>>();
        // Above/below is a local sidebar order, not an IMAP server property.
        self.mailbox_placements.retain(|(name, anchor, _)| discovered.iter().any(|m| &m.name == name)
            && discovered.iter().any(|m| &m.name == anchor));
        for (name, anchor, above) in &self.mailbox_placements {
            if let Some(index) = discovered.iter().position(|m| &m.name == name) {
                let folder = discovered.remove(index);
                let target = discovered.iter().position(|m| &m.name == anchor).unwrap_or(discovered.len());
                discovered.insert((target + usize::from(!*above)).min(discovered.len()), folder);
            }
        }
        self.mailboxes = discovered;
        self.mailbox_warm_queue
            .retain(|name| self.mailboxes.iter().any(|mailbox| &mailbox.name == name));
        if self
            .mailbox_warm_request
            .as_ref()
            .is_some_and(|(_, name)| !self.mailboxes.iter().any(|mailbox| &mailbox.name == name))
        {
            self.mailbox_warm_request = None;
        }
        for name in changed {
            if !self.mailbox_warm_queue.contains(&name) {
                self.mailbox_warm_queue.push_back(name);
            }
        }
    }

    /// Retain the last server snapshot before changing optimistic counts.
    /// This is bounded by the number of discovered mailboxes, not messages.
    pub(super) fn note_optimistic_counts(&mut self, name: &str) {
        if let Some(mailbox) = self
            .mailboxes
            .iter()
            .find(|m| m.name == name && m.counts_known)
        {
            self.count_baselines
                .entry(name.to_owned())
                .or_insert((mailbox.total, mailbox.unread));
        }
        self.queue_count_reconciliation(name);
    }

    pub(super) fn has_inflight_count_writes(&self) -> bool {
        !self.pending_seen.is_empty()
            || !self.pending_seen_counts.is_empty()
            || !self.queued_seen.is_empty()
            || !self.inflight_deferred_seen.is_empty()
            || !self.pending_mutation_labels.is_empty()
    }

    /// A dirty folder can have never-submitted offline operations. Until they
    /// finish or are cancelled, a bare server count cannot include them.
    pub(super) fn has_queued_count_changes(&self, name: &str) -> bool {
        self.count_baselines.contains_key(name)
            && (self.deferred_seen.iter().any(|entry| {
                entry.mailbox == name && Some(entry.validity) == self.imap_uid_validity(name)
            }) || self.deferred_mutations.iter().any(|entry| {
                entry.state == cache::DeferredMutationState::Queued
                    && (entry.mailbox == name
                        || match &entry.kind {
                            cache::DeferredMutationKind::Delete => false,
                            cache::DeferredMutationKind::Move { destination }
                            | cache::DeferredMutationKind::Spam { destination, .. }
                            | cache::DeferredMutationKind::Archive { destination }
                            | cache::DeferredMutationKind::Unarchive { destination } => {
                                destination == name
                            }
                        })
            }))
    }

    /// A mutation invalidates freshness, not the last known display value.
    pub(super) fn queue_count_reconciliation(&mut self, name: &str) {
        self.status_requests.invalidate(name);
        if let Some(mailbox) = self.mailboxes.iter().find(|mailbox| mailbox.name == name) {
            let reason = if mailbox.counts_known {
                StatusReason::Reconcile
            } else {
                StatusReason::Initial
            };
            if !self
                .status_requests
                .pending
                .iter()
                .any(|request| request.name == name && request.reason == reason)
            {
                self.status_requests.enqueue(name.to_owned(), reason);
            }
        }
    }

    pub(super) fn queue_unknown_mailbox_statuses(&mut self, priority: Option<&str>) {
        self.status_requests.retain_mailboxes(&self.mailboxes);
        for mailbox in &self.mailboxes {
            if !mailbox.counts_known {
                self.status_requests
                    .enqueue(mailbox.name.clone(), StatusReason::Initial);
            }
        }
        if let Some(name) = priority {
            self.status_requests.reprioritize(name);
        }
    }

    pub(super) fn queue_status_refresh(&mut self, name: String) {
        // Never accumulate arbitrary names from a stale watcher or an
        // account reload. Pending STATUS work is bounded by folder count.
        if self.mailboxes.iter().any(|mailbox| mailbox.name == name) {
            self.status_requests.enqueue(name, StatusReason::Refresh);
        }
    }
}

/// Periodic fallback checks both the Inbox and the displayed non-Inbox
/// mailbox. IDLE may not be advertised, may disconnect, or may be disabled
/// for huge folders. Only metadata-only STATUS requests are issued.
fn periodic_status_targets(mailboxes: &[Mailbox], active: Option<&str>) -> Vec<String> {
    let mut targets = mailboxes
        .iter()
        .find(|mailbox| mailbox.role == MailboxRole::Inbox)
        .map(|mailbox| vec![mailbox.name.clone()])
        .unwrap_or_default();
    if let Some(name) = active
        && !targets.iter().any(|target| target == name)
        && mailboxes.iter().any(|mailbox| mailbox.name == name)
    {
        targets.push(name.to_owned());
    }
    targets
}

impl App {
    /// Poll Inbox counts for all accounts and the active mailbox for the
    /// visible account. No bodies and no full folder scans.
    pub fn poll_inboxes(&mut self) {
        let visible_account = self.account_index;
        let now = Instant::now();
        let configured = self.inbox_poll_interval;
        let faster_graph = configured == Duration::from_secs(20)
            && self.accounts.iter().any(|account| account.graph);
        for (index, account) in self.accounts.iter_mut().enumerate() {
            if account.capabilities.is_none()
                || account.connecting
                || account.mailboxes_loading
                || account.status_requests.busy()
                || !account.pending_mutation_labels.is_empty()
            {
                continue;
            }
            // Keep IMAP/JMAP's ordinary cadence (including healthy IDLE
            // safety polling) when Graph uses the faster default.
            if faster_graph {
                let interval = if account.graph { Duration::from_secs(5) } else { configured };
                if account.last_periodic_poll.is_some_and(|last| now.duration_since(last) < interval) {
                    continue;
                }
                account.last_periodic_poll = Some(now);
            }
            let active = (index == visible_account)
                .then_some(account.current_mailbox.as_deref())
                .flatten();
            for name in periodic_status_targets(&account.mailboxes, active) {
                let inbox = account.mailboxes.iter().any(|mailbox|
                    mailbox.name == name && mailbox.role == MailboxRole::Inbox);
                if !inbox || account.worker.inbox_poll_due() {
                    account.queue_status_refresh(name);
                }
            }
            Self::pump_mailbox_status(account);
        }
    }

    pub(super) fn pump_mailbox_status(account: &mut AccountState) {
        if account.capabilities.is_none()
            || account.connecting
            || account.status_requests.busy()
            || account.mailboxes_loading
            || account.messages_loading
            || (!account.graph && !account.pending_bodies.is_empty())
            || account.has_inflight_count_writes()
        {
            return;
        }
        // A JMAP push is account-wide: reconcile all mailbox metadata with
        // one list/delta request rather than issuing STATUS for each folder.
        // A dirty bit keeps at most one follow-up if more events arrive.
        if account.pending_account_refresh
            && account.page_inflight.is_none()
            && account.pending_seen.is_empty()
            && account.request_mailbox_list()
        {
            account.pending_account_refresh = false;
            account.push_list_inflight = true;
            return;
        }
        if let Some(request) = account.status_requests.pop_ready(&account.mailboxes) {
            let kind =
                if account.mailboxes.iter().any(|mailbox| {
                    mailbox.name == request.name && mailbox.role == MailboxRole::Inbox
                }) {
                    ActionKind::InboxStatus {
                        name: request.name.clone(),
                        previous: account.inbox_notifications.checkpoint_for(&request.name),
                    }
                } else {
                    ActionKind::MailboxStatus(request.name.clone())
                };
            match account.worker.post(kind) {
                Ok(request_id) => account.status_requests.start(request_id, request),
                Err(_) => account
                    .status_requests
                    .enqueue(request.name, request.reason),
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod reconnect_lifecycle_tests;
