//! Explicit mailbox editing; avoid renaming/deleting a folder with outstanding
//! message mutations or queued drafts referencing it.
use super::*;
use crate::backend::MailboxEdit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MailboxEditorKind { Above, Below, Rename, Delete }

pub(crate) struct MailboxEditor {
    pub kind: MailboxEditorKind,
    pub name: String,
    pub anchor: String,
}

impl App {
    pub(super) fn open_mailbox_editor(&mut self, kind: MailboxEditorKind) {
        let Some(account) = self.account() else { return; };
        let Some(folder) = account.selected_mailbox() else { return; };
        if matches!(kind, MailboxEditorKind::Rename | MailboxEditorKind::Delete)
            && folder.role != MailboxRole::Other
        {
            self.status = StatusLine::error("This mailbox is protected");
            return;
        }
        self.mailbox_edit_input = Some(MailboxEditor { kind, anchor: folder.name.clone(), name: String::new() });
    }

    pub(super) fn handle_mailbox_edit_key(&mut self, key: KeyEvent) {
        let Some(input) = self.mailbox_edit_input.as_mut() else { return; };
        match key.code {
            KeyCode::Esc => self.mailbox_edit_input = None,
            KeyCode::Backspace => { input.name.pop(); }
            KeyCode::Enter => {
                let name = input.name.trim().to_owned();
                let kind = input.kind;
                let anchor = input.anchor.clone();
                if name.is_empty() && kind != MailboxEditorKind::Delete { return; }
                let Some(account) = self.account() else { return; };
                if !account.selected_mailbox().is_some_and(|mailbox| mailbox.name == anchor) {
                    self.status = StatusLine::error("Mailbox selection changed");
                    return;
                }
                if matches!(kind, MailboxEditorKind::Rename | MailboxEditorKind::Delete)
                    && !account.selected_mailbox().is_some_and(|folder| folder.role == MailboxRole::Other)
                {
                    self.status = StatusLine::error("This mailbox is protected");
                    return;
                }
                let edit = match kind {
                    MailboxEditorKind::Above | MailboxEditorKind::Below => MailboxEdit::Create(name.clone()),
                    MailboxEditorKind::Rename => MailboxEdit::Rename { old: anchor.clone(), new: name.clone() },
                    MailboxEditorKind::Delete => MailboxEdit::Delete(anchor.clone()),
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
                        if matches!(kind, MailboxEditorKind::Above | MailboxEditorKind::Below)
                            && let Some(account) = self.account_mut()
                        {
                            account.mailbox_placements.push((name, anchor, kind == MailboxEditorKind::Above));
                        }
                        self.mailbox_edit_input = None;
                        self.mailbox_edit_request = Some((self.account_index, id));
                        self.status = StatusLine::info("Mailbox change in progress…");
                    }
                    Err(_) => self.status = StatusLine::error("Mailbox worker busy"),
                }
            }
            KeyCode::Char(ch) if input.kind != MailboxEditorKind::Delete
                && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && input.name.len() < 1024 && !ch.is_control() => input.name.push(ch),
            _ => {}
        }
    }

    pub(super) fn finish_mailbox_edit(
        &mut self, owner: usize, request: u64, edit: &MailboxEdit, result: &Result<(), String>,
    ) {
        if self.mailbox_edit_request != Some((owner, request)) { return; }
        self.mailbox_edit_request = None;
        if let Some(account) = self.accounts.get_mut(owner) {
            if result.is_err() && let MailboxEdit::Create(name) = edit {
                account.mailbox_placements.retain(|(created, _, _)| created != name);
            }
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
