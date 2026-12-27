//! Explicit mailbox editing; avoid renaming/deleting a folder with outstanding
//! message mutations or queued drafts referencing it.
use super::*;
use crate::backend::MailboxEdit;

impl App {
    pub(super) fn handle_mailbox_edit_key(&mut self, key: KeyEvent) {
        let Some(input) = self.mailbox_edit_input.as_mut() else { return; };
        match key.code {
            KeyCode::Esc => self.mailbox_edit_input = None,
            KeyCode::Backspace => { input.pop(); }
            KeyCode::Char(ch) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && input.len() < 1024 && !ch.is_control() => { input.push(ch); }
            KeyCode::Enter => {
                let command = input.trim().to_owned();
                let Some(account) = self.account() else { return; };
                let Some((verb, value)) = command.split_once(' ') else {
                    self.status = StatusLine::error("Use create NAME, rename NAME, or delete EXACT_CURRENT_NAME");
                    return;
                };
                let value = value.trim();
                if value.is_empty() { return; }
                let edit = match verb {
                    "create" => MailboxEdit::Create(value.to_owned()),
                    "rename" | "delete" => {
                        let Some(folder) = account.selected_mailbox().filter(|m| m.role == MailboxRole::Other) else {
                            self.status = StatusLine::error("Select an unprotected mailbox first");
                            return;
                        };
                        if verb == "delete" {
                            if value != folder.name {
                                self.status = StatusLine::error("Type the exact selected mailbox name to confirm deletion");
                                return;
                            }
                            MailboxEdit::Delete(folder.name.clone())
                        } else {
                            MailboxEdit::Rename { old: folder.name.clone(), new: value.to_owned() }
                        }
                    }
                    _ => { self.status = StatusLine::error("Unknown mailbox command"); return; }
                };
                if account.capabilities.is_none() || account.worker.has_unacknowledged_writes()
                    || !account.deferred_mutations.is_empty() || !account.deferred_seen.is_empty()
                    || !account.deferred_flags.is_empty() || !account.outbox.is_empty()
                    || account.mail_undo.iter().any(super::mail_undo::MailUndo::is_pending)
                    || !account.pending_undo_refresh.is_empty() || self.has_detached_send()
                {
                    self.status = StatusLine::error("Finish pending mail operations before editing folders");
                    return;
                }
                match account.worker.post(ActionKind::EditMailbox(edit)) {
                    Ok(id) => {
                        self.mailbox_edit_input = None;
                        self.mailbox_edit_request = Some((self.account_index, id));
                        self.status = StatusLine::info("Mailbox change in progress…");
                    }
                    Err(_) => self.status = StatusLine::error("Mailbox worker busy"),
                }
            }
            _ => {}
        }
    }

    pub(super) fn finish_mailbox_edit(
        &mut self, owner: usize, request: u64, edit: &MailboxEdit, result: &Result<(), String>,
    ) {
        if self.mailbox_edit_request != Some((owner, request)) { return; }
        self.mailbox_edit_request = None;
        if let Some(account) = self.accounts.get_mut(owner) {
            if let Some(source) = edit.source() {
                // A server-side rename may also change child paths. Drop warm
                // folder snapshots, then let LIST/SELECT validate all IDs.
                let names: Vec<_> = account.mailboxes.iter().map(|m| m.name.clone()).collect();
                for name in names {
                    account.forget_cached_folder(&name);
                    account.unverified_mailboxes.insert(name);
                }
                account.messages.clear();
                account.bodies.clear();
                account.current_mailbox = None;
                account.page_inflight = None;
                account.page_request_id = None;
                account.native_view = None;
                account.local_thread_view = None;
                account.search_query.clear();
                account.reset_inline_threads();
                account.cache_identities.remove(source);
                account.mail_undo.clear();
                account.mail_redo.clear();
                account.waiting_mail_cache.get_mut().clear();
            }
            account.abandon_mailbox_list();
            let _ = account.request_mailbox_list();
        }
        let _ = self.save_undo_checkpoint();
        self.status = match result {
            Ok(()) => StatusLine::info("Mailbox changed; refreshing server list"),
            Err(error) => StatusLine::error(format!("Mailbox change unconfirmed: {error}; review refreshed list")),
        };
    }
}
