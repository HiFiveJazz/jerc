//! Body, attachment and MIME payload completions.

use super::*;

impl App {
    pub(super) fn handle_content_event(&mut self, event: WorkerEvent) {
        let Some(account) = self.accounts.get_mut(event.account) else {
            return;
        };
        match event.kind {
            WorkerEventKind::BodyLoadFailed { error } => {
                if account.body_request_id != Some(event.request_id) {
                    return;
                }
                account.body_request_id = None;
                account.pending_bodies.clear();
                // Selected-body fetches normally use the independent priority
                // IMAP session. Its failure does not prove the foreground
                // mailbox connection is dead; preserve live LIST/SELECT work.
                Self::pump_mailbox_status(account);
                self.status = StatusLine::temporary_error(
                    format!("{}: could not load email: {error}", account.name),
                    Duration::from_secs(8),
                );
            }
            WorkerEventKind::BodyLoaded(body) => {
                if account.body_request_id != Some(event.request_id) {
                    return;
                }
                account.body_request_id = None;
                let id = body.id.clone();
                account.pending_bodies.remove(&id);
                if account.bodies.contains_key(&id) {
                    crate::perf::record("ui_selected_body_duplicate", None, Duration::ZERO, true);
                }
                account.persist_body(&body);
                account.bodies.insert(id.clone(), body);
                account.trim_preview_bodies();

                if (self.message_open || self.preview_split)
                    && account
                        .selected_message()
                        .is_some_and(|message| message.id == id && message.unread())
                {
                    account.request_seen(id, true);
                }
                Self::pump_mailbox_status(account);
            }
            WorkerEventKind::BodyPrefetched { mailbox, body } => {
                if body.openpgp || body.signature != crate::openpgp::Signature::Unavailable {
                    return;
                }
                // The background connection can finish after a folder change,
                // UIDVALIDITY reset, expunge, or account switch. Never apply a
                // body unless it still belongs to the verified visible folder.
                let id = body.id.clone();
                if account.current_mailbox.as_deref() != Some(mailbox.as_str())
                    || account.unverified_mailboxes.contains(&mailbox)
                    || !account.messages.iter().any(|message| message.id == id)
                {
                    crate::perf::record("ui_prefetch_discarded", None, Duration::ZERO, true);
                    return;
                }
                if account.bodies.contains_key(&id) {
                    crate::perf::record("ui_prefetch_duplicate", None, Duration::ZERO, true);
                    return;
                }
                crate::perf::record("ui_prefetch_applied", None, Duration::ZERO, true);
                account.persist_body(&body);
                account.bodies.insert(id.clone(), body);
                account.trim_preview_bodies();
                if event.account == self.account_index
                    && (self.message_open || self.preview_split)
                    && account
                        .selected_message()
                        .is_some_and(|message| message.id == id && message.unread())
                {
                    account.request_seen(id, true);
                }
                // Do not serialize the entire mailbox for every opportunistic
                // body. The regular cache checkpoint saves it when needed.
            }
            WorkerEventKind::RemoteAttachmentsListed {
                mailbox,
                id,
                attachments,
            } => {
                let expected = self.attachment_source.as_ref().is_some_and(
                    |(owner, folder, identity, message)| {
                        *owner == event.account
                            && folder == &mailbox
                            && message == &id
                            && identity.as_ref().is_some_and(|old| {
                                attachments.iter().all(|a| old.same_generation(&a.identity))
                            })
                            && *identity
                                == account
                                    .cache_identities
                                    .get(&mailbox)
                                    .map(CacheIdentity::generation)
                    },
                );
                if self.attachment_pending_request_id != Some(event.request_id) {
                    return;
                }
                if !expected
                    || event.account != self.account_index
                    || account.current_mailbox.as_deref() != Some(mailbox.as_str())
                    || !account.selected_message().is_some_and(|m| m.id == id)
                {
                    self.attachment_pending_request_id = None;
                    self.attachment_pending = None;
                    self.attachment_source = None;
                    return;
                }
                self.show_remote_attachments(attachments);
            }
            WorkerEventKind::RemoteAttachmentCompleted(result) => {
                // A save can finish after the attachment viewer has closed.
                // Remember actual successful writes, not merely queued requests.
                let preference_error =
                    if let Ok(crate::worker::RemoteAttachmentResult::Saved {
                        count, directory, ..
                    }) = &result
                        && *count > 0
                    {
                        self.remember_attachment_save_directory(directory).err()
                    } else {
                        None
                    };
                if self
                    .attachment_source
                    .as_ref()
                    .is_some_and(|(owner, _, _, _)| *owner == event.account)
                {
                    self.finish_remote_attachment(event.request_id, result);
                }
                if let Some(error) = preference_error {
                    self.status = StatusLine::error(format!(
                        "{}; could not save attachment directory preference: {error:#}",
                        self.status.text
                    ));
                }
            }
            WorkerEventKind::AttachmentsLoaded {
                mailbox,
                id,
                attachments,
            } => {
                let expected = self.attachment_source.as_ref().is_some_and(
                    |(owner, folder, identity, wanted)| {
                        *owner == event.account
                            && folder == &mailbox
                            && wanted == &id
                            && *identity
                                == account
                                    .cache_identities
                                    .get(&mailbox)
                                    .map(CacheIdentity::generation)
                    },
                );
                if expected
                    && self.attachment_pending.as_ref() == Some(&id)
                    && self.attachment_pending_request_id == Some(event.request_id)
                {
                    self.attachment_pending_request_id = None;
                    // The user may have selected another email while this MIME
                    // extraction ran. Never pop up the old message's files.
                    if event.account != self.account_index
                        || account.current_mailbox.as_deref() != Some(mailbox.as_str())
                        || !account
                            .selected_message()
                            .is_some_and(|message| message.id == id)
                    {
                        self.attachment_pending = None;
                        self.attachment_source = None;
                        return;
                    }
                    if attachments.is_empty() {
                        self.attachment_pending = None;
                        self.attachment_source = None;
                        self.status = StatusLine::info("no attachments to preview");
                        return;
                    }
                    self.attachment_picker_visible = true;
                    self.remote_attachment_refs.clear();
                    self.remote_transfer_request = None;
                    self.reset_received_attachment_previews();
                    self.attachment_files = Arc::new(attachments);
                    if let Some(source) = self
                        .attachment_source
                        .as_ref()
                        .filter(|(account, _, _, message)| {
                            *account == event.account && message == &id
                        })
                        .cloned()
                    {
                        let total_bytes = self
                            .attachment_files
                            .iter()
                            .map(|file| file.data.len())
                            .sum::<usize>();
                        if total_bytes <= 12 * 1024 * 1024 {
                            self.attachment_cache.retain(|(key, _)| key != &source);
                            self.attachment_cache
                                .push_back((source, Arc::clone(&self.attachment_files)));
                            while self.attachment_cache.len() > 6
                                || self
                                    .attachment_cache
                                    .iter()
                                    .flat_map(|(_, files)| files.iter())
                                    .map(|file| file.data.len())
                                    .sum::<usize>()
                                    > 24 * 1024 * 1024
                            {
                                self.attachment_cache.pop_front();
                            }
                        }
                    }
                    self.attachment_selection = 0;
                    self.attachment_marked.clear();
                    self.attachment_visual_anchor = None;
                    self.attachment_preview = None;
                    self.attachment_preview_identity = None;
                    self.attachment_pending = None;
                    self.queue_attachment_preview();
                    self.status = StatusLine::info(format!(
                        "{} attachment(s) loaded",
                        self.attachment_files.len()
                    ));
                }
            }
            WorkerEventKind::DraftPrepared { id, result } => {
                if !self.pending_draft.as_ref().is_some_and(|pending| {
                    pending.account == event.account
                        && pending.request_id == event.request_id
                        && pending.message_id == id
                }) {
                    return;
                }
                match result {
                    Ok(composer) => {
                        if let Some(pending) = self.pending_draft.as_mut() {
                            pending.composer = Some(*composer);
                        }
                        self.status =
                            StatusLine::info("Draft preview ready: [Y]es edit / [N]o preview");
                    }
                    Err(error) => {
                        self.pending_draft = None;
                        self.status = StatusLine::error(format!("cannot open draft: {error}"));
                    }
                }
            }
            WorkerEventKind::ComposePrepared { id, result } => {
                if !self.pending_compose.as_ref().is_some_and(|pending| {
                    pending.account == event.account
                        && pending.request_id == event.request_id
                        && pending.message_id == id
                }) {
                    return;
                }
                // A cache-only miss is NOT a failure to compose. The editor is
                // already open. Wait for UIDVALIDITY verification before any
                // network operation, while preserving the user's text.
                if result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.as_str() == "original MIME not cached")
                    && self.pending_compose.as_ref().is_some_and(|p| p.cache_only)
                {
                    if let Some(pending) = self.pending_compose.as_mut() {
                        pending.request_id = 0;
                    }
                    self.status = StatusLine::info(
                        "composer open; original not cached, waiting for verified mailbox",
                    );
                    return;
                }
                let pending = self.pending_compose.take().expect("matching source");
                match result {
                    Ok(prepared) => {
                        let signature = self.accounts.get(pending.account)
                            .and_then(|account| account.mailbox_signatures.get(&pending.mailbox)
                                .map(String::as_str).or(account.signature.as_deref()))
                            .filter(|signature| !signature.trim().is_empty()).map(str::to_owned);
                        if let Some(composer) = self.composer.as_mut() {
                            Self::merge_prepared_compose(composer, *prepared, &pending);
                            if let Some(signature) = signature {
                                let delimiter = format!("\n\n-- \n{signature}\n");
                                let offset = composer.body.lines().scan(0usize, |position, line| {
                                    let start = *position;
                                    *position += line.len() + 1;
                                    Some((start, line))
                                }).find(|(_, line)| line.starts_with("On ") && line.ends_with(" wrote:")
                                    || line.starts_with(crate::outgoing::FORWARD_SEPARATOR))
                                    .map_or(composer.body.len(), |(offset, _)| offset);
                                let cursor_offset = composer.body[..offset].chars().count();
                                composer.body.insert_str(offset, &delimiter);
                                if composer.field == ComposeField::Body && composer.cursor > cursor_offset {
                                    composer.cursor += delimiter.chars().count();
                                }
                            }
                        }
                        self.resumed_draft_account = None;
                        self.status = StatusLine::info("original MIME ready; editor preserved");
                    }
                    Err(error) => {
                        // Leave the partial editor protected from sending or
                        // replacing a complete forward with a text-only one.
                        self.status = StatusLine::error(format!(
                            "cannot load original MIME: {error}; local draft remains editable"
                        ));
                    }
                }
            }
            WorkerEventKind::MessageExported { path } => {
                self.status = StatusLine::notify_for(
                    format!("raw message exported to {}", path.display()),
                    Duration::from_secs(8),
                );
            }
            _ => unreachable!("worker event routed to wrong handler"),
        }
    }
}
