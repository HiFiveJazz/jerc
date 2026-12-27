//! Cross-account cached search and unified Inbox. Every hit retains its real
//! account, folder, and protocol identity. No synthetic UIDs enter the worker.
use super::*;

#[derive(Debug, Clone)]
pub(crate) struct GlobalHit {
    account: usize,
    mailbox: String,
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
    pending_g: bool,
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
            editing: !inbox_only, scroll: 0, height: 1, smooth_target: None, pending_g: false,
            origin_account: self.account_index,
            origin_mailbox: self.account().and_then(|account| account.current_mailbox.clone()),
        });
        self.status = StatusLine::context(if inbox_only { "Unified Inbox · cached" } else { "Global Search · cached" });
        self.refresh_global_view();
    }

    fn refresh_global_view(&mut self) {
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
                let hidden = account.hidden_mail_ids();
                for summary in messages {
                    if account.current_mailbox.as_ref() == Some(name) && hidden.contains(&summary.id) {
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
        self.status = StatusLine::context("ready");
    }

    pub(super) fn handle_global_key(&mut self, key: KeyEvent) {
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
                KeyCode::Esc | KeyCode::Enter => view.editing = false,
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
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('j' | 'k') => {
                    let delta = if key.code == KeyCode::Char('j') { SMOOTH_SCROLL_ROWS } else { -SMOOTH_SCROLL_ROWS };
                    let base = view.smooth_target.unwrap_or(view.selected);
                    view.smooth_target = Some(bounded_index(base, view.rows.len(), delta));
                }
                KeyCode::Char('r') => self.refresh_global_view(),
                _ => {}
            }
            return;
        }
        view.smooth_target = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.close_global_view(),
            KeyCode::Char('/') => view.editing = true,
            KeyCode::Up | KeyCode::Char('k') => view.selected = view.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => view.selected = (view.selected + 1).min(view.rows.len().saturating_sub(1)),
            KeyCode::PageUp => view.selected = view.selected.saturating_sub(view.height.max(1)),
            KeyCode::PageDown => view.selected = (view.selected + view.height.max(1)).min(view.rows.len().saturating_sub(1)),
            KeyCode::Char('g') if view.pending_g => { view.selected = 0; view.pending_g = false; }
            KeyCode::Char('g') => view.pending_g = true,
            KeyCode::Char('G') => view.selected = view.rows.len().saturating_sub(1),
            KeyCode::Enter => {
                let Some(hit) = view.rows.get(view.selected).cloned() else { return; };
                self.open_global_hit(hit);
            }
            KeyCode::Char('?') => self.open_help(),
            _ => {}
        }
    }

    fn open_global_hit(&mut self, hit: GlobalHit) {
        let Some(account) = self.accounts.get(hit.account) else { return; };
        let Some(folder) = account.mailboxes.iter().position(|folder| folder.name == hit.mailbox) else {
            self.status = StatusLine::error("Mailbox changed; refresh global search");
            return;
        };
        self.select_account(hit.account);
        self.close_message();
        let Some(account) = self.account_mut() else { return; };
        if account.current_mailbox.as_deref() != Some(hit.mailbox.as_str()) || account.native_view.is_some() {
            account.save_current_cache();
            account.persist_current_navigation();
            account.mailbox_index = folder;
            Self::activate_selected_mailbox(account, false);
        }
        let generation = account.cache_identities.get(&hit.mailbox).map(CacheIdentity::generation);
        if generation != hit.generation {
            self.status = StatusLine::error("Mailbox identity changed; refresh global search");
            return;
        }
        let Some(index) = account.messages.iter().position(|message| message.id == hit.summary.id) else {
            self.status = StatusLine::error("Result no longer loaded; refresh global search");
            return;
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
            self.open_selection();
        } else {
            self.status = StatusLine::error("Result no longer available");
        }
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
