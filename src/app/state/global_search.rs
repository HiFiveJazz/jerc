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
}

impl App {
    pub(super) fn open_global_view(&mut self, inbox_only: bool) {
        self.global_view = Some(GlobalView {
            inbox_only, query: String::new(), selected: 0, rows: Vec::new(),
        });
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
                }
            }
        }
        rows.sort_unstable_by(|left, right|
            right.summary.timestamp.cmp(&left.summary.timestamp)
                .then(left.account.cmp(&right.account))
                .then(left.mailbox.cmp(&right.mailbox))
                .then(left.summary.id.0.cmp(&right.summary.id.0)));
        rows.truncate(1000);
        view.rows = rows;
        view.selected = view.selected.min(view.rows.len().saturating_sub(1));
    }

    pub(crate) fn global_hit_label(&self, hit: &GlobalHit) -> String {
        let account = self.accounts.get(hit.account).map_or("?", |a| a.name.as_str());
        format!("{} / {}  |  {}  |  {}", account, hit.mailbox,
            hit.summary.from_address, hit.summary.subject)
    }

    pub(super) fn handle_global_key(&mut self, key: KeyEvent) {
        let Some(view) = self.global_view.as_mut() else { return; };
        match key.code {
            KeyCode::Esc => self.global_view = None,
            KeyCode::Up => view.selected = view.selected.saturating_sub(1),
            KeyCode::Down => view.selected = (view.selected + 1).min(view.rows.len().saturating_sub(1)),
            KeyCode::PageUp => view.selected = view.selected.saturating_sub(10),
            KeyCode::PageDown => view.selected = (view.selected + 10).min(view.rows.len().saturating_sub(1)),
            KeyCode::Backspace => { view.query.pop(); view.selected = 0; self.refresh_global_view(); }
            KeyCode::Char('r') if key.modifiers == KeyModifiers::CONTROL => self.refresh_global_view(),
            KeyCode::Char(ch) if !key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL)
                && !ch.is_control() && view.query.len() < 4096 => {
                view.query.push(ch); view.selected = 0; self.refresh_global_view();
            }
            KeyCode::Enter => {
                let Some(hit) = view.rows.get(view.selected).cloned() else { return; };
                self.global_view = None;
                self.open_global_hit(hit);
            }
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

#[cfg(test)]
#[path = "global_search_tests.rs"]
mod tests;
