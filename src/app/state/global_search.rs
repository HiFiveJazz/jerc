//! Cross-account cached search and unified Inbox. Every hit retains its real
//! account, folder, and protocol identity. No synthetic UIDs enter the worker.
use super::*;

#[derive(Debug, Clone)]
pub(crate) struct GlobalHit {
    pub(crate) account: usize,
    pub(crate) mailbox: String,
    generation: Option<CacheIdentity>,
    pub(crate) summary: MessageSummary,
}

pub(crate) struct GlobalView {
    pub(crate) inbox_only: bool,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) rows: Vec<GlobalHit>,
    pub(crate) editing: bool,
    pub(crate) scroll: usize,
    pub(crate) height: usize,
    pub(crate) smooth_target: Option<usize>,
    pub(crate) visual_anchor: Option<usize>,
    pub(crate) marked: HashSet<usize>,
    pending_delete: Option<Vec<GlobalHit>>,
    pending_g: bool,
    count: Option<usize>,
    preview_hit: Option<GlobalHit>,
    origin_account: usize,
    origin_mailbox: Option<String>,
}

impl App {
    pub(super) fn open_global_view(&mut self, inbox_only: bool) {
        if self.global_view.as_ref().is_some_and(|view| view.inbox_only == inbox_only) {
            self.close_global_view();
            return;
        }
        if self.global_view.is_some() { self.close_global_view(); }
        self.global_view = Some(GlobalView {
            inbox_only, query: String::new(), selected: 0, rows: Vec::new(),
            editing: !inbox_only, scroll: 0, height: 1, smooth_target: None, pending_g: false, count: None, visual_anchor: None, marked: HashSet::new(), pending_delete: None,
            preview_hit: None,
            origin_account: self.account_index,
            origin_mailbox: self.account().and_then(|account| account.current_mailbox.clone()),
        });
        self.status = StatusLine::context(if inbox_only { "Unified Inbox · cached" } else { "Global Search · cached" });
        self.refresh_global_view();
    }

    pub(super) fn refresh_global_view(&mut self) {
        let Some(view) = self.global_view.as_mut() else { return; };
        let query = view.query.to_lowercase();
        let mut rows = Vec::new();
        for (owner, account) in self.accounts.iter().enumerate() {
            for folder in &account.mailboxes {
                if view.inbox_only && folder.role != MailboxRole::Inbox { continue; }
                let name = &folder.name;
                let (messages, generation) = if account.current_mailbox.as_ref() == Some(name)
                    && account.native_view.is_none()
                {
                    (account.canonical_messages(), account.cache_identities.get(name))
                } else if let Some(cache) = account.mailbox_cache.get(name) {
                    (cache.messages.as_slice(), cache.identity.as_ref())
                } else { continue; };
                let hidden = account.waiting_mail_projection(name).0;
                for summary in messages {
                    if hidden.contains(&summary.id) {
                        continue;
                    }
                    if !query.is_empty() && ![
                        summary.subject.as_str(), summary.from_name.as_str(),
                        summary.from_address.as_str(), summary.to.as_str(),
                        summary.cc.as_str(), name.as_str(), account.name.as_str(),
                    ].iter().any(|field| field.to_lowercase().contains(&query)) {
                        continue;
                    }
                    rows.push(GlobalHit {
                        account: owner, mailbox: name.clone(),
                        generation: generation.map(CacheIdentity::generation),
                        summary: summary.clone(),
                    });
                    if rows.len() >= 2000 {
                        sort_hits(&mut rows);
                        rows.truncate(1000);
                    }
                }
            }
        }
        sort_hits(&mut rows);
        rows.truncate(1000);
        view.rows = rows;
        view.preview_hit = None;
        view.visual_anchor = None;
        view.marked.clear();
        view.selected = view.selected.min(view.rows.len().saturating_sub(1));
        view.smooth_target = None;
    }

    fn close_global_view(&mut self) {
        let Some(view) = self.global_view.take() else { return; };
        self.select_account(view.origin_account);
        if let Some(account) = self.account_mut()
            && let Some(folder) = view.origin_mailbox.as_ref()
            && let Some(index) = account.mailboxes.iter().position(|mailbox| &mailbox.name == folder)
            && account.current_mailbox.as_ref() != Some(folder)
        {
            account.save_current_cache();
            account.persist_current_navigation();
            account.mailbox_index = index;
            Self::activate_selected_mailbox(account, false);
        }
        if self.preview_split && let Some(account) = self.account_mut() {
            account.request_selected_body();
            Self::mark_cached_selected_seen(account);
        }
        self.status = StatusLine::context("ready");
    }

    pub(super) fn handle_global_key(&mut self, key: KeyEvent) {
        if self.global_view.as_ref().is_some_and(|view| view.pending_delete.is_some()) {
            if matches!(key.code, KeyCode::Enter | KeyCode::Char('y' | 'Y')) && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                let hits = self.global_view.as_mut().and_then(|view| view.pending_delete.take()).unwrap_or_default();
                self.confirmation = None;
                self.global_mutate(hits, true);
            } else if matches!(key.code, KeyCode::Esc | KeyCode::Char('n' | 'N' | 'd')) {
                if let Some(view) = self.global_view.as_mut() { view.pending_delete = None; }
                self.confirmation = None;
            } else if matches!(key.code, KeyCode::Down | KeyCode::Up | KeyCode::Char('j' | 'k')) {
                self.handle_confirmation_key(key);
            }
            return;
        }
        let key = if self.global_view.as_ref().is_some_and(|view| !view.editing) {
            self.keymap.translate("mail", key)
        } else { key };
        if key.code == KeyCode::Char('F') {
            self.open_global_view(false);
            return;
        }
        if key.code == KeyCode::Char('i') && key.modifiers == KeyModifiers::ALT {
            self.open_global_view(true);
            return;
        }
        let Some(view) = self.global_view.as_mut() else { return; };
        if view.editing {
            match key.code {
                KeyCode::Esc => self.close_global_view(),
                KeyCode::Enter => view.editing = false,
                KeyCode::Backspace => { view.query.pop(); view.selected = 0; self.refresh_global_view(); }
                KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    view.query.clear(); view.selected = 0; self.refresh_global_view();
                }
                KeyCode::Char(ch) if !key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL)
                    && !ch.is_control() && view.query.len() < 4096 => {
                    view.query.push(ch); view.selected = 0; self.refresh_global_view();
                }
                _ => {}
            }
            return;
        }
        if let KeyCode::Char(digit @ '0'..='9') = key.code
            && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && (digit != '0' || view.count.is_some())
        {
            view.count = Some(view.count.unwrap_or(0).saturating_mul(10)
                .saturating_add(digit.to_digit(10).unwrap_or(0) as usize).min(MAX_COUNT_PREFIX));
            return;
        }
        let count = view.count.take().unwrap_or(1);
        let amount = count.min(isize::MAX as usize) as isize;
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('j' | 'J' | 'k' | 'K') | KeyCode::Enter => {
                    let delta = if matches!(key.code, KeyCode::Char('j' | 'J') | KeyCode::Enter) { SMOOTH_SCROLL_ROWS } else { -SMOOTH_SCROLL_ROWS };
                    let base = view.smooth_target.unwrap_or(view.selected);
                    view.smooth_target = Some(bounded_index(base, view.rows.len(), delta));
                }
                KeyCode::Char('d' | 'u') => {
                    let step = (view.height / 2).max(1) as isize;
                    let delta = if key.code == KeyCode::Char('d') { step } else { -step };
                    view.selected = bounded_index(view.selected, view.rows.len(), delta);
                }
                KeyCode::Char('r') => self.refresh_global_view(),
                KeyCode::Char('c') => self.handle_command(Command::Quit),
                _ => {}
            }
            return;
        }
        view.smooth_target = None;
        let second_g = view.pending_g && key.code == KeyCode::Char('g');
        view.pending_g = false;
        match key.code {
            KeyCode::Esc if view.visual_anchor.is_some() || !view.marked.is_empty() => {
                view.visual_anchor = None;
                view.marked.clear();
            }
            KeyCode::Esc => self.close_global_view(),
            KeyCode::Char('q') => self.handle_command(Command::Quit),
            KeyCode::Char('v' | 'V') if !view.rows.is_empty() => {
                view.visual_anchor = if view.visual_anchor.is_some() { None } else { Some(view.selected) };
            }
            KeyCode::Char(' ') if !view.rows.is_empty() => {
                if let Some(anchor) = view.visual_anchor.take() {
                    for index in anchor.min(view.selected)..=anchor.max(view.selected) {
                        view.marked.insert(index);
                    }
                } else {
                    if !view.marked.remove(&view.selected) {
                        view.marked.insert(view.selected);
                    }
                    view.selected = (view.selected + 1).min(view.rows.len() - 1);
                }
            }
            KeyCode::Char('d' | 'D' | 'm') => {
                let hits = view.selected_hits();
                if hits.is_empty() { return; }
                if key.code == KeyCode::Char('m') {
                    self.global_mutate(hits, false);
                } else if key.code == KeyCode::Char('D') {
                    self.global_mutate(hits, true);
                } else {
                    let items = hits.iter().map(|hit| MailReviewItem {
                        subject: hit.summary.subject.clone(),
                        from_address: hit.summary.from_address.clone(),
                    }).collect();
                    self.confirmation = Some(MutationConfirmation {
                        prompt: format!("Delete {} message(s)? Permanent in Trash or if no Trash.", hits.len()), items,
                        review: ReviewScroll::default(), source: String::new(), ids: Vec::new(), kind: MutationKind::Delete,
                    });
                    view.pending_delete = Some(hits);
                }
            }
            KeyCode::Char('p') => {
                view.preview_hit = None;
                self.handle_command(Command::TogglePreviewSplit);
            }
            KeyCode::Char('b') => self.handle_command(Command::ToggleSidebar),
            KeyCode::Char('/') => view.editing = true,
            KeyCode::Up | KeyCode::Char('k') => view.selected = bounded_index(view.selected, view.rows.len(), -amount),
            KeyCode::Down | KeyCode::Char('j') => view.selected = bounded_index(view.selected, view.rows.len(), amount),
            KeyCode::PageUp => view.selected = view.selected.saturating_sub(view.height.max(1)),
            KeyCode::PageDown => view.selected = (view.selected + view.height.max(1)).min(view.rows.len().saturating_sub(1)),
            KeyCode::Char('g') if second_g => view.selected = 0,
            KeyCode::Char('g') => view.pending_g = true,
            KeyCode::Home | KeyCode::Char('0') => view.selected = 0,
            KeyCode::Char('H') => view.selected = view.scroll.min(view.rows.len().saturating_sub(1)),
            KeyCode::Char('M') => view.selected = (view.scroll + view.height / 2).min(view.rows.len().saturating_sub(1)),
            KeyCode::Char('L') => view.selected = (view.scroll + view.height.saturating_sub(1)).min(view.rows.len().saturating_sub(1)),
            KeyCode::Char('G') | KeyCode::End => view.selected = view.rows.len().saturating_sub(1),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                let Some(hit) = view.rows.get(view.selected).cloned() else { return; };
                self.open_global_hit(hit);
            }
            KeyCode::Char('?') => self.open_help(),
            _ => {}
        }
    }

    // Group by physical mailbox and use the ordinary undo-aware mutation and
    // Seen paths. Check a fresh generation and row membership before each
    // submission; no synthetic or cross-mailbox UIDs can reach the worker.
    fn global_mutate(&mut self, hits: Vec<GlobalHit>, delete: bool) {
        let seen = hits.iter().any(|hit| self.accounts.get(hit.account)
            .and_then(|account| account.cached_folder_summary(&hit.mailbox, &hit.summary.id))
            .unwrap_or(&hit.summary).unread());
        let mut groups = std::collections::BTreeMap::<(usize, String), Vec<GlobalHit>>::new();
        for hit in hits {
            groups.entry((hit.account, hit.mailbox.clone())).or_default().push(hit);
        }
        let mut skipped = 0;
        let mut accepted = 0;
        for ((owner, folder), group) in groups {
            let Some(index) = self.accounts.get(owner).and_then(|a| a.mailboxes.iter().position(|m| m.name == folder)) else {
                skipped += group.len(); continue;
            };
            self.select_account(owner);
            let Some(account) = self.account_mut() else { skipped += group.len(); continue; };
            if account.current_mailbox.as_deref() != Some(folder.as_str()) || account.native_view.is_some() {
                account.save_current_cache();
                account.persist_current_navigation();
                account.mailbox_index = index;
                Self::activate_selected_mailbox(account, false);
            }
            let generation = account.cache_identities.get(&folder).map(CacheIdentity::generation);
            let hidden = account.hidden_mail_ids();
            let ids = group.iter().filter(|hit| generation.is_some() && hit.generation == generation
                && !hidden.contains(&hit.summary.id)
                && account.messages.iter().any(|message| message.id == hit.summary.id))
                .map(|hit| hit.summary.id.clone()).collect::<Vec<_>>();
            skipped += group.len() - ids.len();
            if ids.is_empty() { continue; }
            if delete {
                let kind = if account.mailboxes[index].role == MailboxRole::Trash {
                    MutationKind::Delete
                } else if let Some(trash) = account.mailboxes.iter().find(|m| m.role == MailboxRole::Trash) {
                    MutationKind::Move { destination: trash.name.clone() }
                } else { MutationKind::Delete };
                let count = ids.len();
                self.start_mutation(folder, ids, kind);
                if self.status.is_error { skipped += count; } else { accepted += count; }
            } else {
                let changes = account.messages.iter().filter(|m| ids.contains(&m.id) && m.unread() == seen)
                    .map(|m| m.id.clone()).collect::<Vec<_>>();
                if !account.can_remember_seen(changes.len()) { skipped += ids.len(); continue; }
                let failed = account.request_seen_many(changes.iter().cloned(), seen);
                account.remember_seen(changes.into_iter().filter(|id| !failed.contains(id)).collect(), !seen);
                accepted += ids.len() - failed.len();
                skipped += failed.len();
            }
        }
        self.refresh_global_view();
        self.status = if skipped == 0 { StatusLine::info(format!("Queued {accepted} message(s)")) }
            else { StatusLine::error(format!("Queued {accepted}; skipped {skipped} stale or busy message(s)")) };
    }

    /// Resolve a unified/search row into the real account and folder used
    /// by the ordinary reader. Browsing cached hits does not refresh a folder
    /// on each cursor movement.
    fn focus_global_hit(&mut self, hit: &GlobalHit, refresh: bool) -> bool {
        let Some(account) = self.accounts.get(hit.account) else { return false; };
        let Some(folder) = account.mailboxes.iter().position(|folder| folder.name == hit.mailbox) else {
            self.status = StatusLine::error("Mailbox changed; refresh global search");
            return false;
        };
        self.select_account(hit.account);
        let Some(account) = self.account_mut() else { return false; };
        if account.current_mailbox.as_deref() != Some(hit.mailbox.as_str()) || account.native_view.is_some() {
            account.save_current_cache();
            account.persist_current_navigation();
            account.mailbox_index = folder;
            if refresh || !account.restore_cached_mailbox(&hit.mailbox) {
                Self::activate_selected_mailbox(account, false);
            }
        }
        let generation = account.cache_identities.get(&hit.mailbox).map(CacheIdentity::generation);
        if generation != hit.generation {
            self.status = StatusLine::error("Mailbox identity changed; refresh global search");
            return false;
        }
        let Some(index) = account.messages.iter().position(|message| message.id == hit.summary.id) else {
            self.status = StatusLine::error("Result no longer loaded; refresh global search");
            return false;
        };
        // Expand the relevant conversation without changing the user's
        // threading preference. Never open a different representative.
        account.local_thread_view = None;
        account.search_query.clear();
        account.message_index = index;
        if account.collapsed_threads() {
            let members = account.inline_group_ids();
            account.expanded_threads.extend(members);
        }
        account.keep_message_cursor_visible();
        if account.selected_message().is_some_and(|message| message.id == hit.summary.id) {
            true
        } else {
            self.status = StatusLine::error("Result no longer available");
            false
        }
    }

    fn open_global_hit(&mut self, hit: GlobalHit) {
        self.close_message();
        if self.focus_global_hit(&hit, true) {
            self.open_selection();
        }
    }

    /// Called by the shared browser layout only while its split is visible.
    /// A selection change issues one ordinary reader request. Repainting,
    /// including an error repaint, never repeats the request.
    pub(crate) fn prepare_global_preview(&mut self) -> bool {
        let Some(view) = self.global_view.as_ref() else { return false; };
        let Some(hit) = view.rows.get(view.selected).cloned() else { return false; };
        let same_target = view.preview_hit.as_ref().is_some_and(|previous|
            previous.account == hit.account && previous.mailbox == hit.mailbox
                && previous.generation == hit.generation && previous.summary.id == hit.summary.id);
        let resolved = self.account_index == hit.account && self.account().is_some_and(|account|
            account.current_mailbox.as_ref() == Some(&hit.mailbox)
                && account.cache_identities.get(&hit.mailbox).map(CacheIdentity::generation) == hit.generation
                && account.selected_message().is_some_and(|message| message.id == hit.summary.id));
        if same_target {
            return resolved;
        }
        if view.smooth_target.is_some() {
            return false;
        }
        if let Some(view) = self.global_view.as_mut() {
            view.preview_hit = Some(hit.clone());
        }
        let status = self.status.clone();
        if !self.focus_global_hit(&hit, false) {
            return false;
        }
        self.status = status;
        self.reader_navigation = ReaderNavigation::default();
        self.reader_image = None;
        self.reader_image_pending = None;
        self.reader_image_size_hint = None;
        if let Some(account) = self.account_mut() {
            account.preview_scroll = 0;
            account.request_selected_body();
            Self::mark_cached_selected_seen(account);
        }
        true
    }
}

impl GlobalView {
    pub(crate) fn in_visual_range(&self, index: usize) -> bool {
        self.visual_anchor.is_some_and(|anchor| (anchor.min(self.selected)..=anchor.max(self.selected)).contains(&index))
    }

    fn selected_hits(&self) -> Vec<GlobalHit> {
        self.rows.iter().enumerate().filter(|(index, _)| {
            if self.visual_anchor.is_none() && self.marked.is_empty() { *index == self.selected }
            else { self.in_visual_range(*index) || self.marked.contains(index) }
        }).map(|(_, hit)| hit.clone()).collect()
    }
}

fn sort_hits(rows: &mut [GlobalHit]) {
    rows.sort_unstable_by(|left, right| right.summary.timestamp.cmp(&left.summary.timestamp)
        .then(left.account.cmp(&right.account)).then(left.mailbox.cmp(&right.mailbox))
        .then(left.summary.id.0.cmp(&right.summary.id.0)));
}

#[cfg(test)]
#[path = "global_search_tests.rs"]
mod tests;
