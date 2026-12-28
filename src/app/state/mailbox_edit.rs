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
    pub cursor: usize,
    pub insert: bool,
    pending_delete: bool,
}

impl MailboxEditor {
    fn delete_range(&mut self, start: usize, end: usize) {
        let start_byte = crate::app::vim::byte_offset(&self.name, start);
        let end_byte = crate::app::vim::byte_offset(&self.name, end);
        self.name.replace_range(start_byte..end_byte, "");
        self.cursor = start.min(self.name.chars().count());
    }

    fn edit(&mut self, key: KeyEvent) {
        let len = self.name.chars().count();
        self.cursor = self.cursor.min(len);
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.code == KeyCode::Char('w') { self.delete_range(0, len); }
            return;
        }
        if key.modifiers.contains(KeyModifiers::ALT) { return; }
        if self.insert {
            match key.code {
                KeyCode::Esc => { self.insert = false; self.cursor = self.cursor.saturating_sub(1); }
                KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
                KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
                KeyCode::Home => self.cursor = 0,
                KeyCode::End => self.cursor = len,
                KeyCode::Backspace if self.cursor > 0 => self.delete_range(self.cursor - 1, self.cursor),
                KeyCode::Delete if self.cursor < len => self.delete_range(self.cursor, self.cursor + 1),
                KeyCode::Char(ch) if !ch.is_control() && self.name.len() + ch.len_utf8() <= 1024 => {
                    self.name.insert(crate::app::vim::byte_offset(&self.name, self.cursor), ch);
                    self.cursor += 1;
                }
                _ => {}
            }
            return;
        }
        use crate::app::vim::{word_start, word_end};
        let deleting = std::mem::take(&mut self.pending_delete);
        let target = match key.code {
            KeyCode::Char('h') | KeyCode::Left => self.cursor.saturating_sub(1),
            KeyCode::Char('l') | KeyCode::Right => (self.cursor + 1).min(len),
            KeyCode::Char('0') | KeyCode::Home => 0,
            KeyCode::Char('$') | KeyCode::End => len,
            KeyCode::Char('w' | 'W') => word_start(&self.name, self.cursor, false, key.code == KeyCode::Char('W')),
            KeyCode::Char('b' | 'B') => word_start(&self.name, self.cursor, true, key.code == KeyCode::Char('B')),
            KeyCode::Char('e' | 'E') => word_end(&self.name, self.cursor, key.code == KeyCode::Char('E')),
            KeyCode::Char('d') if deleting => { self.delete_range(0, len); return; }
            KeyCode::Char('d') => { self.pending_delete = true; return; }
            KeyCode::Char('x') if self.cursor < len => { self.delete_range(self.cursor, self.cursor + 1); return; }
            KeyCode::Char('i' | 'a' | 'I' | 'A') => {
                self.cursor = match key.code {
                    KeyCode::Char('a') => (self.cursor + 1).min(len),
                    KeyCode::Char('I') => 0,
                    KeyCode::Char('A') => len,
                    _ => self.cursor,
                };
                self.insert = true;
                return;
            }
            _ => return,
        };
        if deleting {
            let end = if matches!(key.code, KeyCode::Char('e' | 'E')) { target.saturating_add(1).min(len) } else { target };
            self.delete_range(self.cursor.min(end), self.cursor.max(end));
        } else {
            self.cursor = target.min(len.saturating_sub(1));
        }
    }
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
        let name = if kind == MailboxEditorKind::Rename { folder.name.clone() } else { String::new() };
        let cursor = name.chars().count();
        self.mailbox_edit_input = Some(MailboxEditor { kind, anchor: folder.name.clone(), name, cursor, insert: true, pending_delete: false });
    }

    pub(super) fn handle_mailbox_edit_key(&mut self, key: KeyEvent) {
        let Some(input) = self.mailbox_edit_input.as_mut() else { return; };
        match key.code {
            KeyCode::Esc if !input.insert || input.kind == MailboxEditorKind::Delete => self.mailbox_edit_input = None,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => self.mailbox_edit_input = None,
            KeyCode::Enter => {
                let name = input.name.trim().to_owned();
                let kind = input.kind;
                let anchor = input.anchor.clone();
                if name.is_empty() && kind != MailboxEditorKind::Delete { return; }
                if kind == MailboxEditorKind::Rename && name == anchor { self.mailbox_edit_input = None; return; }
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
            _ if input.kind != MailboxEditorKind::Delete => input.edit(key),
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
            let renamed = if result.is_ok() {
                if let MailboxEdit::Rename { old, new } = edit {
                    let neighbor = account.mailboxes.iter().position(|m| &m.name == old).and_then(|at| {
                        account.mailboxes.get(at + 1).map(|m| (m.name.clone(), true))
                            .or_else(|| at.checked_sub(1).and_then(|i| account.mailboxes.get(i)).map(|m| (m.name.clone(), false)))
                    });
                    let already_placed = account.mailbox_placements.iter().any(|(name, _, _)| name == old);
                    for (name, anchor, _) in &mut account.mailbox_placements {
                        if name == old { *name = new.clone(); }
                        if anchor == old { *anchor = new.clone(); }
                    }
                    if !already_placed && let Some((anchor, above)) = neighbor {
                        account.mailbox_placements.push((new.clone(), anchor, above));
                    }
                    Some(new.clone())
                } else { None }
            } else { None };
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
                account.current_mailbox = renamed.clone();
                if let Some(name) = &renamed { account.unverified_mailboxes.insert(name.clone()); }
                account.message_index = 0;
                account.message_view_offset = 0;
                account.next_page_offset = 0;
                account.has_more = false;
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
