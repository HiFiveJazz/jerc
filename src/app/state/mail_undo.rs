//! Bounded, per-account undo history. Never retain MIME bodies or guess UIDs.
use super::*;

const HISTORY_LIMIT: usize = 32;
const IDS_LIMIT: usize = 512;
const GRACE: Duration = Duration::from_secs(10);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) enum MailUndo {
    // The actual draft remains in App::detached_send. This marker is
    // session-only: a checkpoint must never replay a previously staged send.
    #[serde(skip)]
    Send { due: Instant },
    Seen {
        mailbox: String,
        identity: Option<CacheIdentity>,
        ids: Vec<MessageId>,
        previous: bool,
    },
    Mutation {
        source: String,
        identity: Option<CacheIdentity>,
        ids: Vec<MessageId>,
        kind: MutationKind,
        state: UndoState,
        #[serde(default)]
        rows: Vec<(usize, MessageSummary)>,
    },
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) enum UndoState {
    Waiting(#[serde(with = "deadline_serde")] Instant),
    Queued,
    InFlight(u64),
    Ready(Box<crate::backend::MoveUndo>),
    Unavailable,
}

impl MailUndo {
    pub(super) fn is_pending(&self) -> bool {
        matches!(
            self,
            Self::Send { .. }
                | Self::Mutation {
                    state: UndoState::Waiting(_) | UndoState::Queued | UndoState::InFlight(_),
                    ..
                }
        )
    }

    fn waiting_deadline(&self, account: &AccountState) -> Option<Instant> {
        match self {
            Self::Send { due } => Some(*due),
            Self::Mutation {
                state: UndoState::Waiting(due),
                identity,
                source,
                ..
            } if !matches!(identity, Some(CacheIdentity::Jmap { .. } | CacheIdentity::Graph { .. }))
                || (account.capabilities.is_some()
                    && !account.connecting
                    && !account.unverified_mailboxes.contains(source)) =>
            {
                Some(*due)
            }
            _ => None,
        }
    }
}

pub(super) struct WaitingMailProjection {
    identity: Option<CacheIdentity>,
    ids: Arc<HashSet<MessageId>>,
    unread: usize,
}

fn empty_hidden_ids() -> Arc<HashSet<MessageId>> {
    static EMPTY: std::sync::OnceLock<Arc<HashSet<MessageId>>> = std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(Arc::default))
}

impl AccountState {
    fn undo_identity(&self, mailbox: &str) -> Option<CacheIdentity> {
        self.cache_identities
            .get(mailbox)
            .map(CacheIdentity::generation)
    }

    fn push_undo(&mut self, entry: MailUndo) -> bool {
        if self.mail_undo.len() >= HISTORY_LIMIT {
            let Some(index) = self.mail_undo.iter().position(|entry| !entry.is_pending()) else {
                return false;
            };
            self.mail_undo.remove(index);
        }
        self.mail_undo.push_back(entry);
        self.waiting_mail_cache.get_mut().clear();
        true
    }

    pub(super) fn can_remember_seen(&self, count: usize) -> bool {
        self.pending_undo_refresh.is_empty()
            && count <= IDS_LIMIT
            && (self.mail_undo.len() < HISTORY_LIMIT
                || self.mail_undo.iter().any(|entry| !entry.is_pending()))
    }

    pub(super) fn stage_send_undo(&mut self) -> bool {
        let due = Instant::now() + self.send_delay;
        if !self.pending_undo_refresh.is_empty()
            || !self.push_undo(MailUndo::Send {
                due,
            })
        {
            return false;
        }
        self.mail_redo.clear();
        true
    }

    /// Pending actions only affect the view. Keep canonical rows, pagination
    /// and the persistent cache intact until the operation is submitted.
    pub(super) fn waiting_mail_projection(&self, mailbox: &str) -> (Arc<HashSet<MessageId>>, usize) {
        let identity = self.cache_identities.get(mailbox);
        let mut cache = self.waiting_mail_cache.borrow_mut();
        if let Some(cached) = cache.get(mailbox) {
            let same = match (cached.identity.as_ref(), identity) {
                (Some(a), Some(b)) => a.same_generation(b),
                (None, None) => true,
                _ => false,
            };
            if same {
                return (Arc::clone(&cached.ids), cached.unread);
            }
        }
        let mut ids = HashSet::new();
        let mut unread = 0;
        for entry in &self.mail_undo {
            if let MailUndo::Mutation {
                source,
                identity: original,
                ids: pending,
                state: UndoState::Waiting(_),
                rows,
                ..
            } = entry
                && source == mailbox
                && match (original.as_ref(), identity) {
                    (Some(a), Some(b)) => a.same_generation(b),
                    (None, None) => true,
                    _ => false,
                }
            {
                ids.extend(pending.iter().cloned());
                unread += rows.iter().filter(|(_, row)| row.unread()).count();
            }
        }
        if ids.is_empty() {
            cache.remove(mailbox);
            return (empty_hidden_ids(), 0);
        }
        let ids = Arc::new(ids);
        // Bound the cache even if a server repeatedly renames mailboxes.
        if cache.len() >= self.mailboxes.len().max(1) {
            cache.clear();
        }
        cache.insert(
            mailbox.to_owned(),
            WaitingMailProjection {
                identity: identity.map(CacheIdentity::generation),
                ids: Arc::clone(&ids),
                unread,
            },
        );
        (ids, unread)
    }

    pub(super) fn hidden_mail_ids(&self) -> Arc<HashSet<MessageId>> {
        self.current_mailbox
            .as_deref()
            .map_or_else(empty_hidden_ids, |mailbox| {
                self.waiting_mail_projection(mailbox).0
            })
    }

    /// Waiting rows affect the display only, never the server baseline.
    pub(crate) fn displayed_mailbox_unread(&self, mailbox: &Mailbox) -> usize {
        mailbox
            .unread
            .saturating_sub(self.waiting_mail_projection(&mailbox.name).1)
    }

    /// Staged rows survive paging, view switches and cache eviction. Their
    /// count is the same estimate already displayed during the undo window.
    pub(super) fn staged_mutation_counts(&self, source: &str, ids: &[MessageId]) -> (usize, usize) {
        self.mail_undo
            .iter()
            .rev()
            .find_map(|entry| match entry {
                MailUndo::Mutation {
                    source: name,
                    ids: selected,
                    rows,
                    ..
                } if name == source && selected.as_slice() == ids => Some((
                    rows.len(),
                    rows.iter().filter(|(_, row)| row.unread()).count(),
                )),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub(super) fn refresh_mail_undo_view(&mut self) {
        self.smooth_message_target = None;
        self.last_prefetch_anchor = None;
        let visible = self.visible_message_indices_shared();
        if !visible.contains(&self.message_index) {
            self.message_index = visible
                .iter()
                .copied()
                .find(|&index| index >= self.message_index)
                .or_else(|| visible.last().copied())
                .unwrap_or(0);
            self.preview_scroll = 0;
            self.smooth_preview_target = None;
        }
        self.keep_message_cursor_visible();
    }

    pub(super) fn remember_seen(&mut self, ids: Vec<MessageId>, previous: bool) -> bool {
        if ids.is_empty() || ids.len() > IDS_LIMIT {
            return false;
        }
        let Some(mailbox) = self.current_mailbox.clone() else {
            return false;
        };
        self.mail_redo.clear();
        self.push_undo(MailUndo::Seen {
            identity: self.undo_identity(&mailbox),
            mailbox,
            ids,
            previous,
        })
    }

    pub(super) fn note_undo_submitted(&mut self, source: &str, ids: &[MessageId], request: u64) {
        for entry in self.mail_undo.iter_mut().rev() {
            if let MailUndo::Mutation {
                source: mailbox,
                ids: selected,
                state,
                ..
            } = entry
                && mailbox.as_str() == source
                && selected.as_slice() == ids
                && matches!(state, UndoState::Queued)
            {
                *state = UndoState::InFlight(request);
                break;
            }
        }
    }

    pub(super) fn finish_mail_undo(
        &mut self,
        request: u64,
        receipt: Option<crate::backend::MoveUndo>,
    ) {
        for entry in &mut self.mail_undo {
            if let MailUndo::Mutation { state, rows, .. } = entry
                && matches!(state, UndoState::InFlight(id) if *id == request)
            {
                *state = receipt.clone().map_or(UndoState::Unavailable, |receipt| {
                    UndoState::Ready(Box::new(receipt))
                });
                // Release the allocation: completed entries retain no staged rows.
                drop(std::mem::take(rows));
                break;
            }
        }
        if let Some((source, destination, redo, mut entry)) =
            self.pending_undo_refresh.remove(&request)
        {
            if let Some(receipt) = receipt {
                if let MailUndo::Mutation { state, rows, .. } = &mut entry {
                    *state = UndoState::Ready(Box::new(receipt));
                    drop(std::mem::take(rows));
                }
                if redo {
                    self.push_undo(entry);
                } else {
                    if self.mail_redo.len() >= HISTORY_LIMIT {
                        self.mail_redo.pop_front();
                    }
                    self.mail_redo.push_back(entry);
                }
            }
            for mailbox in [source, destination] {
                self.invalidate_remote_folder(&mailbox);
                self.invalidate_sync_checkpoint(&mailbox);
                if self.current_mailbox.as_deref() == Some(mailbox.as_str()) {
                    // Supersede a pre-undo page response. Never apply a stale
                    // optimistic inverse to the currently selected messages.
                    self.page_request_id = None;
                    self.page_inflight = None;
                    self.restore_message_index = Some(self.message_index);
                    let _ = self.request_mailbox_page(mailbox, 0);
                } else {
                    self.rewarm_mailbox(&mailbox);
                }
            }
        }
    }
}

impl App {
    /// Stage an operation before any destructive network request or durable
    /// replay record exists. A crash during the grace period leaves mail intact.
    pub(super) fn start_mutation(
        &mut self,
        source: String,
        ids: Vec<MessageId>,
        kind: MutationKind,
    ) {
        if ids.is_empty() {
            return;
        }
        let preview_split = self.preview_split;
        let Some(account) = self.account_mut() else {
            return;
        };
        if account.unverified_mailboxes.contains(&source)
            && (account.cache_writer.is_none() || account.imap_uid_validity(&source).is_none())
        {
            self.status = StatusLine::error("offline action requires a cached IMAP UIDVALIDITY");
            return;
        }
        if !account.pending_undo_refresh.is_empty() {
            self.status = StatusLine::error("mail action still syncing");
            return;
        }
        if ids.len() > IDS_LIMIT {
            self.status = StatusLine::error("too many messages; select at most 512 per action");
            return;
        }
        if account.mail_undo.iter().any(|entry| matches!(entry,
            MailUndo::Mutation { source: mailbox, ids: pending, state: UndoState::Waiting(_) | UndoState::Queued | UndoState::InFlight(_), .. }
                if mailbox == &source && pending.iter().any(|id| ids.contains(id))))
            || account.deferred_mutations.iter().any(|entry| entry.mailbox == source && entry.ids.iter().any(|id| ids.contains(id)))
        {
            self.status = StatusLine::error("a mailbox action is already pending for this selection");
            return;
        }
        let label = match &kind {
            MutationKind::Delete => "deleting message(s)…",
            MutationKind::Archive { .. } => "archiving message(s)…",
            MutationKind::Spam { junk, .. } => if *junk { "reporting spam…" } else { "reporting not spam…" },
            MutationKind::Move { destination }
                if account.mailboxes.iter().any(|mailbox| {
                    mailbox.name == *destination && mailbox.role == MailboxRole::Trash
                }) =>
            {
                "deleting message(s) to Trash…"
            }
            MutationKind::Move { .. } => "moving message(s)…",
        };
        let identity = account.undo_identity(&source);
        let rows = account
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| ids.contains(&message.id))
            .map(|(position, message)| (position, message.clone()))
            .collect();
        if !account.push_undo(MailUndo::Mutation {
            source,
            identity,
            ids,
            kind,
            state: UndoState::Waiting(Instant::now() + GRACE),
            rows,
        }) {
            self.status = StatusLine::error("mail undo queue full; wait for pending actions");
            return;
        }
        account.mail_redo.clear();
        account.refresh_mail_undo_view();
        if preview_split {
            account.request_selected_body();
        }
        if account.visible_message_indices_shared().is_empty() && account.has_more {
            let _ = account.request_next_page();
        }
        self.visual_anchor = None;
        self.message_marked.clear();
        if self.message_open {
            self.close_message();
        }
        self.status = StatusLine::temporary(label, Duration::from_secs(2));
    }

    pub fn has_waiting_mail_actions(&self) -> bool {
        self.accounts.iter().any(|a| {
            a.mail_undo.iter().any(|entry| {
                matches!(
                    entry,
                    MailUndo::Send { .. }
                        | MailUndo::Mutation {
                            state: UndoState::Waiting(_),
                            ..
                        }
                )
            })
        })
    }

    pub fn mail_undo_deadline(&self) -> Option<Instant> {
        self.accounts
            .iter()
            .flat_map(|account| {
                account
                    .mail_undo
                    .iter()
                    .filter_map(move |entry| entry.waiting_deadline(account))
            })
            .min()
    }

    /// Only needed for send-specific progress and draft recovery. Submission
    /// itself is scheduled by mail_undo_deadline / commit_due_mail_actions.
    pub(super) fn send_grace_deadline(&self) -> Option<Instant> {
        let held = self.detached_send.as_ref()?;
        self.accounts
            .get(held.account)?
            .mail_undo
            .iter()
            .find_map(|entry| match entry {
                MailUndo::Send { due } => Some(*due),
                _ => None,
            })
    }

    /// The runtime wakes at the exact deadline, not via an idle polling thread.
    pub fn commit_due_mail_actions(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for index in 0..self.accounts.len() {
            loop {
                let account = &self.accounts[index];
                let next = account.mail_undo.iter().position(|entry| {
                    entry
                        .waiting_deadline(account)
                        .is_some_and(|due| due <= now)
                });
                let Some(position) = next else {
                    break;
                };
                if matches!(
                    self.accounts[index].mail_undo[position],
                    MailUndo::Send { .. }
                ) {
                    // Remove the cancellable marker BEFORE submission. Once
                    // posted, u must never attempt to recall or retry email.
                    self.accounts[index].mail_undo.remove(position);
                    if self
                        .detached_send
                        .as_ref()
                        .is_some_and(|held| held.account == index)
                    {
                        self.submit_detached_send(false);
                    }
                    changed = true;
                    continue;
                }
                self.accounts[index].waiting_mail_cache.get_mut().clear();
                let (source, identity, ids, kind) =
                    match &mut self.accounts[index].mail_undo[position] {
                        MailUndo::Mutation {
                            source,
                            identity,
                            ids,
                            kind,
                            state,
                            ..
                        } => {
                            *state = UndoState::Queued;
                            (source.clone(), identity.clone(), ids.clone(), kind.clone())
                        }
                        _ => unreachable!(),
                    };
                let source_visible =
                    self.accounts[index].current_mailbox.as_deref() == Some(source.as_str());
                let active_source = index == self.account_index && source_visible;
                let anchor = if active_source {
                    self.visual_anchor
                        .and_then(|row| self.accounts[index].messages.get(row))
                        .filter(|message| !ids.contains(&message.id))
                        .map(|message| message.id.clone())
                } else {
                    None
                };
                // The canonical rows still exist, so commit can apply the
                // existing cache/count update exactly once. Preserve the
                // selected message ID while indices shift underneath it.
                let selected = if source_visible {
                    self.accounts[index]
                        .messages
                        .get(self.accounts[index].message_index)
                        .filter(|message| !ids.contains(&message.id))
                        .map(|message| message.id.clone())
                } else {
                    None
                };
                let result = if self.accounts[index].undo_identity(&source) != identity {
                    Err("mailbox identity changed; action cancelled, refresh first".to_owned())
                } else {
                    self.accounts[index].commit_mail_mutation(&source, &ids, &kind)
                };
                match result {
                    Ok(label) => {
                        if source_visible {
                            let account = &mut self.accounts[index];
                            if let Some(row) = selected.as_ref().and_then(|id| {
                                account
                                    .messages
                                    .iter()
                                    .position(|message| &message.id == id)
                            }) {
                                account.message_index = row;
                            }
                            account.refresh_mail_undo_view();
                        }
                        if active_source {
                            self.visual_anchor = anchor.as_ref().and_then(|id| {
                                self.accounts[index]
                                    .messages
                                    .iter()
                                    .position(|message| &message.id == id)
                            });
                            self.message_marked.retain(|id| !ids.contains(id));
                            if self.message_open
                                && self.accounts[index].selected_message().map(|m| &m.id)
                                    != selected.as_ref()
                            {
                                self.close_message();
                            }
                        }
                        if index == self.account_index {
                            self.status = StatusLine::temporary(label, Duration::from_secs(2));
                        }
                    }
                    Err(error) => {
                        if let MailUndo::Mutation { state, .. } =
                            &mut self.accounts[index].mail_undo[position]
                        {
                            *state = UndoState::Unavailable;
                        }
                        if source_visible {
                            self.accounts[index].refresh_mail_undo_view();
                        }
                        self.status =
                            StatusLine::error(format!("{}: {error}", self.accounts[index].name));
                    }
                }
                changed = true;
            }
        }
        changed
    }

    pub(super) fn undo_mail_action(&mut self) -> bool {
        let preview_split = self.preview_split;
        let focus_restored = !self.message_open && self.visual_anchor.is_none();
        let Some(account) = self.account_mut() else {
            return false;
        };
        if !account.pending_undo_refresh.is_empty() {
            self.status = StatusLine::info("undo still syncing; wait for confirmation");
            return false;
        }
        let Some(entry) = account.mail_undo.pop_back() else {
            self.status = StatusLine::temporary("nothing to undo", Duration::from_secs(2));
            return false;
        };
        account.waiting_mail_cache.get_mut().clear();
        let mut keep = None;
        let mut success = false;
        let mut redo = None;
        let status = match entry {
            MailUndo::Send { .. } => {
                // The stack already popped this marker. Restore the exact
                // draft; only an explicit new confirmation can send it again.
                if self
                    .detached_send
                    .as_ref()
                    .is_some_and(|held| held.account == self.account_index)
                {
                    return self.restore_detached_send(true);
                }
                self.status = StatusLine::error("pending send draft not found");
                return false;
            }
            MailUndo::Seen {
                mailbox,
                identity,
                ids,
                previous,
            } => {
                if account.current_mailbox.as_deref() != Some(mailbox.as_str())
                    || account.undo_identity(&mailbox) != identity
                {
                    keep = Some(MailUndo::Seen {
                        mailbox: mailbox.clone(),
                        identity,
                        ids,
                        previous,
                    });
                    StatusLine::error(format!("return to {mailbox} to undo read/unread"))
                } else if ids
                    .iter()
                    .any(|id| !account.messages.iter().any(|message| &message.id == id))
                {
                    keep = Some(MailUndo::Seen {
                        mailbox,
                        identity,
                        ids,
                        previous,
                    });
                    StatusLine::error("undo needs the original messages loaded")
                } else {
                    let failed = account.request_seen_many(ids.clone(), previous);
                    if failed.is_empty() {
                        success = true;
                        redo = Some(MailUndo::Seen {
                            mailbox,
                            identity,
                            ids,
                            previous: !previous,
                        });
                        StatusLine::temporary("undid read/unread", Duration::from_secs(2))
                    } else {
                        keep = Some(MailUndo::Seen {
                            mailbox,
                            identity,
                            ids: failed,
                            previous,
                        });
                        StatusLine::error("some flag changes still pending; retry after sync")
                    }
                }
            }
            MailUndo::Mutation {
                source,
                identity,
                ids,
                kind,
                state: UndoState::Waiting(_),
                rows,
            } => {
                if account.current_mailbox.as_deref() == Some(source.as_str()) {
                    // Focus the first restored visible row so the change is
                    // obvious even when it would otherwise be above the viewport.
                    if focus_restored
                        && account.undo_identity(&source) == identity
                        && let Some(row) = account
                            .visible_message_indices_shared()
                            .iter()
                            .copied()
                            .find(|&row| ids.contains(&account.messages[row].id))
                    {
                        account.message_index = row;
                        account.preview_scroll = 0;
                    }
                    account.refresh_mail_undo_view();
                    if preview_split {
                        account.request_selected_body();
                    }
                }
                success = true;
                redo = Some(MailUndo::Mutation {
                    source,
                    identity,
                    ids,
                    kind,
                    rows,
                    state: UndoState::Waiting(Instant::now()),
                });
                StatusLine::temporary("mail action undone", Duration::from_secs(2))
            }
            MailUndo::Mutation {
                source,
                identity,
                ids,
                kind,
                state: UndoState::Ready(receipt),
                rows,
            } => {
                let (from, to) = receipt.folders();
                let refresh = (from.to_owned(), to.to_owned());
                if account.capabilities.is_none() || account.connecting {
                    keep = Some(MailUndo::Mutation {
                        source,
                        identity,
                        ids,
                        kind,
                        state: UndoState::Ready(receipt),
                        rows,
                    });
                    StatusLine::error("reconnect before undoing a completed move")
                } else if let Ok(request) = account.worker.post(ActionKind::UndoMove {
                    receipt: receipt.as_ref().clone(),
                }) {
                    account
                        .pending_mutation_labels
                        .insert(request, "mail action undone");
                    account.pending_undo_refresh.insert(
                        request,
                        (
                            refresh.0,
                            refresh.1,
                            false,
                            MailUndo::Mutation {
                                source,
                                identity,
                                ids,
                                kind,
                                state: UndoState::Ready(receipt),
                                rows,
                            },
                        ),
                    );
                    // Stop counted undo until the inverse is acknowledged; no
                    // assumption that the server actually applied it yet.
                    StatusLine::context("undo syncing with server")
                } else {
                    keep = Some(MailUndo::Mutation {
                        source,
                        identity,
                        ids,
                        kind,
                        state: UndoState::Ready(receipt),
                        rows,
                    });
                    StatusLine::error("mail worker busy; retry later")
                }
            }
            MailUndo::Mutation {
                source,
                identity,
                ids,
                kind,
                state: UndoState::Queued,
                rows,
            } => match account.cancel_queued_mail_mutation(&source, &ids, &rows) {
                Ok(()) => {
                    success = true;
                    redo = Some(MailUndo::Mutation {
                        source,
                        identity,
                        ids,
                        kind,
                        rows,
                        state: UndoState::Waiting(Instant::now()),
                    });
                    StatusLine::temporary("queued mail action cancelled", Duration::from_secs(2))
                }
                Err(error) => {
                    keep = Some(MailUndo::Mutation {
                        source,
                        identity,
                        ids,
                        kind,
                        state: UndoState::Queued,
                        rows,
                    });
                    StatusLine::error(error)
                }
            },
            entry @ MailUndo::Mutation {
                state: UndoState::InFlight(_),
                ..
            } => {
                keep = Some(entry);
                StatusLine::error("mail action still syncing; retry after confirmation")
            }
            MailUndo::Mutation {
                state: UndoState::Unavailable,
                ..
            } => StatusLine::error("last action cannot be undone safely"),
        };
        if let Some(entry) = keep {
            account.mail_undo.push_back(entry);
            account.waiting_mail_cache.get_mut().clear();
        }
        if let Some(entry) = redo {
            if account.mail_redo.len() >= HISTORY_LIMIT {
                account.mail_redo.pop_front();
            }
            account.mail_redo.push_back(entry);
        }
        self.status = status;
        success
    }
}

// A normal shutdown writes one atomic checkpoint for all accounts. Consume it
// before accepting new input so a subsequent crash cannot replay a stale snapshot.
const CHECKPOINT_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
struct UndoCheckpoint {
    version: u8,
    accounts: Vec<(String, VecDeque<MailUndo>, VecDeque<MailUndo>)>,
    contacts: VecDeque<super::contacts::ContactChange>,
    contact_redo: VecDeque<super::contacts::ContactChange>,
}

type BorrowedAccountUndo<'a> = (
    &'a str,
    Vec<std::borrow::Cow<'a, MailUndo>>,
    &'a VecDeque<MailUndo>,
);

#[derive(serde::Serialize)]
struct BorrowedUndoCheckpoint<'a> {
    version: u8,
    accounts: Vec<BorrowedAccountUndo<'a>>,
    contacts: &'a VecDeque<super::contacts::ContactChange>,
    contact_redo: &'a VecDeque<super::contacts::ContactChange>,
}

mod deadline_serde {
    use super::*;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::{SystemTime, UNIX_EPOCH};
    pub fn serialize<S: Serializer>(due: &Instant, serializer: S) -> Result<S::Ok, S::Error> {
        let remaining = due.saturating_duration_since(Instant::now()).min(GRACE);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            + remaining;
        serializer.serialize_u64(timestamp.as_millis().min(u128::from(u64::MAX)) as u64)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Instant, D::Error> {
        let timestamp = Duration::from_millis(u64::deserialize(deserializer)?);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Ok(Instant::now() + timestamp.saturating_sub(now).min(GRACE))
    }
}

pub(super) fn checkpoint_path(config: &Config) -> Option<PathBuf> {
    if cfg!(test) || std::env::var_os("JERC_DISABLE_CACHE").is_some() {
        return None;
    }
    let path = config
        .config_path
        .clone()
        .unwrap_or_else(crate::config::default_config_path);
    let hash = aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA256,
        path.to_string_lossy().as_bytes(),
    );
    let key = hash.as_ref()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Some(
        crate::paths::data_dir()?
            .join("undo")
            .join(format!("{key}.json")),
    )
}

fn valid_history(entries: &VecDeque<MailUndo>) -> bool {
    entries.len() <= HISTORY_LIMIT
        && entries.iter().all(|entry| match entry {
            MailUndo::Send { .. } => false,
            MailUndo::Seen { ids, .. } => !ids.is_empty() && ids.len() <= IDS_LIMIT,
            MailUndo::Mutation { ids, rows, .. } => {
                !ids.is_empty()
                    && ids.len() <= IDS_LIMIT
                    && rows.len() <= ids.len()
                    && rows.iter().all(|(_, row)| ids.contains(&row.id))
            }
        })
}

impl App {
    pub(super) fn save_undo_checkpoint(&mut self) -> std::io::Result<()> {
        if self.send_grace_deadline().is_some() {
            return Err(std::io::Error::other(
                "pending send is session-only; undo or finish it first",
            ));
        }
        let Some(path) = self.undo_checkpoint_path.as_ref() else {
            return if self.has_waiting_mail_actions() {
                Err(std::io::Error::other("undo storage unavailable"))
            } else {
                Ok(())
            };
        };
        if self.accounts.iter().any(|a| {
            a.mail_undo.iter().any(|entry| {
                matches!(
                    entry,
                    MailUndo::Mutation {
                        state: UndoState::Waiting(_),
                        identity: None,
                        ..
                    }
                )
            })
        }) {
            return Err(std::io::Error::other(
                "pending mailbox action has no durable server identity",
            ));
        }
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("undo path has no parent"))?;
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
        use std::borrow::Cow;
        let checkpoint = BorrowedUndoCheckpoint {
            version: 1,
            accounts: self
                .accounts
                .iter()
                .map(|account| {
                    let history = account
                        .mail_undo
                        .iter()
                        .map(|entry| {
                            if matches!(
                                entry,
                                MailUndo::Mutation {
                                    state: UndoState::InFlight(_),
                                    ..
                                }
                            ) {
                                let mut entry = entry.clone();
                                if let MailUndo::Mutation { state, .. } = &mut entry {
                                    *state = UndoState::Unavailable;
                                }
                                Cow::Owned(entry)
                            } else {
                                Cow::Borrowed(entry)
                            }
                        })
                        .collect();
                    (account.undo_key.as_str(), history, &account.mail_redo)
                })
                .collect(),
            contacts: &self.contact_undo,
            contact_redo: &self.contact_redo,
        };
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        crate::cache::write_json_buffered(&mut file, &checkpoint)?;
        if file.as_file().metadata()?.len() > CHECKPOINT_LIMIT {
            return Err(std::io::Error::other("undo history exceeds storage limit"));
        }
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        #[cfg(unix)]
        if let Err(error) = std::fs::File::open(parent).and_then(|dir| dir.sync_all()) {
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn restore_undo_checkpoint(&mut self) {
        use std::io::Read;
        let Some(path) = self.undo_checkpoint_path.as_ref() else {
            return;
        };
        let result = (|| -> std::io::Result<UndoCheckpoint> {
            let metadata = std::fs::symlink_metadata(path)?;
            if !metadata.is_file() || metadata.len() > CHECKPOINT_LIMIT {
                return Err(std::io::Error::other("invalid undo checkpoint"));
            }
            let mut bytes = Vec::new();
            std::fs::File::open(path)?
                .take(CHECKPOINT_LIMIT + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > CHECKPOINT_LIMIT {
                return Err(std::io::Error::other("undo checkpoint too large"));
            }
            let checkpoint: UndoCheckpoint =
                serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
            if checkpoint.version != 1
                || !checkpoint
                    .accounts
                    .iter()
                    .all(|(_, history, redo)| valid_history(history) && valid_history(redo))
                || checkpoint.contacts.len() > HISTORY_LIMIT
                || checkpoint.contact_redo.len() > HISTORY_LIMIT
            {
                return Err(std::io::Error::other("invalid undo history"));
            }
            // Atomically claim the file. A second process cannot claim it too.
            std::fs::remove_file(path)?;
            #[cfg(unix)]
            if let Some(parent) = path.parent() {
                std::fs::File::open(parent)?.sync_all()?;
            }
            Ok(checkpoint)
        })();
        match result {
            Ok(checkpoint) => {
                for (key, mut history, redo) in checkpoint.accounts {
                    if let Some(account) = self.accounts.iter_mut().find(|a| a.undo_key == key) {
                        for entry in &mut history {
                            if let MailUndo::Mutation {
                                source,
                                identity,
                                ids,
                                state,
                                ..
                            } = entry
                            {
                                // The journal wins over a checkpoint, including NeedsReview.
                                if let Some(record) = account
                                    .deferred_mutations
                                    .iter()
                                    .find(|r| r.mailbox == *source && r.ids == *ids)
                                {
                                    *state = if record.state == cache::DeferredMutationState::Queued
                                    {
                                        UndoState::Queued
                                    } else {
                                        UndoState::Unavailable
                                    };
                                } else if matches!(
                                    state,
                                    UndoState::Queued | UndoState::InFlight(_)
                                ) || (matches!(state, UndoState::Waiting(_))
                                    && (identity.is_none()
                                        || account.undo_identity(source) != *identity))
                                {
                                    *state = UndoState::Unavailable;
                                }
                            }
                        }
                        account.mail_undo = history;
                        account.waiting_mail_cache.get_mut().clear();
                        account.mail_redo = redo;
                        account.refresh_mail_undo_view();
                    }
                }
                self.contact_undo = checkpoint.contacts;
                self.contact_redo = checkpoint.contact_redo;
                self.trim_contact_history();
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                self.startup_warnings
                    .push(format!("Undo history could not be restored: {error}"));
                // Preserve unreadable history rather than silently replacing it.
                self.undo_checkpoint_path = None;
            }
        }
    }

    pub(super) fn redo_mail_action(&mut self) -> bool {
        let Some(account) = self.account_mut() else {
            return false;
        };
        if !account.pending_undo_refresh.is_empty() {
            self.status = StatusLine::info("mail action still syncing");
            return false;
        }
        let Some(entry) = account.mail_redo.pop_back() else {
            self.status = StatusLine::temporary("nothing to redo", Duration::from_secs(2));
            return false;
        };
        match entry {
            MailUndo::Send { .. } => {
                // An undone send reopens Compose, never a redo-able SMTP request.
                self.status = StatusLine::error("confirm the restored draft to send again");
                return false;
            }
            MailUndo::Seen {
                mailbox,
                identity,
                ids,
                previous,
            } => {
                if account.current_mailbox.as_deref() != Some(mailbox.as_str())
                    || account.undo_identity(&mailbox) != identity
                    || !account.can_remember_seen(ids.len())
                    || ids.iter().any(|id| {
                        !account
                            .messages
                            .iter()
                            .any(|m| &m.id == id && m.unread() == previous)
                    })
                {
                    account.mail_redo.push_back(MailUndo::Seen {
                        mailbox,
                        identity,
                        ids,
                        previous,
                    });
                    self.status = StatusLine::error("original read states changed; cannot redo");
                    return false;
                }
                let failed = account.request_seen_many(ids.clone(), previous);
                let applied = ids
                    .into_iter()
                    .filter(|id| !failed.contains(id))
                    .collect::<Vec<_>>();
                if !applied.is_empty() {
                    account.push_undo(MailUndo::Seen {
                        mailbox: mailbox.clone(),
                        identity: identity.clone(),
                        ids: applied,
                        previous: !previous,
                    });
                }
                if !failed.is_empty() {
                    account.mail_redo.push_back(MailUndo::Seen {
                        mailbox,
                        identity,
                        ids: failed,
                        previous,
                    });
                    self.status = StatusLine::error("some flag changes could not be redone");
                    return false;
                }
            }
            MailUndo::Mutation {
                source,
                identity,
                ids,
                kind,
                rows,
                state: UndoState::Ready(receipt),
            } => {
                let (from, to) = receipt.folders();
                let refresh = (from.to_owned(), to.to_owned());
                if account.capabilities.is_none()
                    || account.connecting
                    || !account.can_remember_seen(ids.len())
                {
                    account.mail_redo.push_back(MailUndo::Mutation {
                        source,
                        identity,
                        ids,
                        kind,
                        rows,
                        state: UndoState::Ready(receipt),
                    });
                    self.status = StatusLine::error("reconnect before redoing a completed move");
                    return false;
                }
                if let Ok(request) = account.worker.post(ActionKind::UndoMove {
                    receipt: receipt.as_ref().clone(),
                }) {
                    account
                        .pending_mutation_labels
                        .insert(request, "mail action redone");
                    account.pending_undo_refresh.insert(
                        request,
                        (
                            refresh.0,
                            refresh.1,
                            true,
                            MailUndo::Mutation {
                                source,
                                identity,
                                ids,
                                kind,
                                rows,
                                state: UndoState::Ready(receipt),
                            },
                        ),
                    );
                    self.status = StatusLine::context("redo syncing with server");
                } else {
                    account.mail_redo.push_back(MailUndo::Mutation {
                        source,
                        identity,
                        ids,
                        kind,
                        rows,
                        state: UndoState::Ready(receipt),
                    });
                    self.status = StatusLine::error("mail worker busy; retry later");
                }
                return false;
            }
            MailUndo::Mutation {
                source,
                identity,
                ids,
                kind,
                rows,
                state,
            } => {
                if !matches!(state, UndoState::Waiting(_))
                    || account.current_mailbox.as_deref() != Some(source.as_str())
                    || account.undo_identity(&source) != identity
                    || ids
                        .iter()
                        .any(|id| !account.messages.iter().any(|m| &m.id == id))
                {
                    account.mail_redo.push_back(MailUndo::Mutation {
                        source,
                        identity,
                        ids,
                        kind,
                        rows,
                        state,
                    });
                    self.status = StatusLine::error("original messages unavailable; cannot redo");
                    return false;
                }
                // start_mutation clears redo for a new action, but this is a replay.
                let remaining = std::mem::take(&mut account.mail_redo);
                self.start_mutation(source.clone(), ids.clone(), kind.clone());
                let account = self.account_mut().expect("account exists");
                account.mail_redo = remaining;
                if self.status.is_error {
                    self.account_mut()
                        .expect("account exists")
                        .mail_redo
                        .push_back(MailUndo::Mutation {
                            source,
                            identity,
                            ids,
                            kind,
                            rows,
                            state,
                        });
                    return false;
                }
            }
        }
        self.status = StatusLine::temporary("mail action redone", Duration::from_secs(2));
        true
    }
}
