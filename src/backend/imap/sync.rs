//! Bounded IMAP synchronization extensions. The ordinary UID/FLAGS and full
//! header paths remain the fallback for unsupported or inconsistent servers.
use super::*;
use io_imap::codec::{ResponseCodec, decode::Decoder};
use io_imap::coroutine::{ImapCoroutine, ImapCoroutineState};
use io_imap::rfc2177::idle::{ImapIdle, ImapIdleOptions, ImapIdleYield};
use io_imap::types::{
    command::FetchModifier,
    response::{Data, Response},
};
use std::io::Read;
use std::sync::Arc;

/// A checkpoint is valid only for the exact UID/flag set fetched from the
/// server. A local flag edit, a partial cache, or appended pages invalidate
/// this proof without requiring a separate on-disk journal.
pub(super) fn page_fingerprint(
    validity: u32,
    next: u32,
    messages: &[crate::model::MessageSummary],
) -> Option<[u8; 32]> {
    let mut rows = messages.iter().map(|row| {
        let (generation, uid) = ImapBackend::decode_uid(&row.id).ok()?;
        (generation == validity && uid < next).then_some((uid, row.flags))
    }).collect::<Option<Vec<_>>>()?;
    rows.sort_unstable_by_key(|row| row.0);
    if rows.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    let bytes = serde_json::to_vec(&rows).ok()?;
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes).as_ref().try_into().ok()
}

pub(super) fn uid_flags(items: &[MessageDataItem<'_>]) -> Option<(u32, MessageFlags)> {
    let (mut uid, mut flags) = (None, None);
    for item in items {
        match item {
            MessageDataItem::Uid(value) => uid = Some(value.get()),
            MessageDataItem::Flags(value) => flags = Some(flags_from_imap(value.as_ref())),
            _ => {}
        }
    }
    Some((uid?, flags?))
}

/// Use the codec already shipped with io-imap rather than splitting mailbox
/// names on spaces. LIST and STATUS may occur in either order, and a folder
/// without an authoritative STATUS must retain unknown counts.
pub(super) fn decode_list_status(raw: &[Vec<u8>]) -> Result<Vec<Mailbox>> {
    let lines = imap_threads::checked_response(raw)?;
    let codec = ResponseCodec::new();
    let mut folders = HashMap::new();
    let mut counts = HashMap::new();
    for line in lines {
        let bytes = format!("{line}\r\n");
        let (remaining, response) = codec.decode(bytes.as_bytes())
            .map_err(|_| anyhow!("invalid IMAP LIST-STATUS response"))?;
        anyhow::ensure!(remaining.is_empty(), "trailing bytes in IMAP LIST-STATUS");
        match response {
            Response::Data(Data::List { items, mailbox, .. }) => {
                if !mailbox_is_selectable(&items) {
                    continue;
                }
                let name = mailbox_to_name(&mailbox);
                let role = role_from_attributes(&items).unwrap_or_else(|| role_for_name(&name));
                anyhow::ensure!(folders.insert(name, role).is_none(), "duplicate IMAP LIST mailbox");
            }
            Response::Data(Data::Status { mailbox, items }) => {
                let (mut total, mut unread) = (None, None);
                for item in items.iter() {
                    match item {
                        StatusDataItem::Messages(value) => total = Some(*value as usize),
                        StatusDataItem::Unseen(value) => unread = Some(*value as usize),
                        _ => {}
                    }
                }
                let name = mailbox_to_name(&mailbox);
                let value = validate_status_counts(total, unread)?;
                anyhow::ensure!(counts.insert(name, value).is_none(), "duplicate IMAP STATUS mailbox");
            }
            _ => {}
        }
    }
    let mut folders = folders.into_iter().map(|(name, role)| {
        let count = counts.remove(&name);
        let (total, unread) = count.unwrap_or_default();
        Mailbox { name, role, total, unread, counts_known: count.is_some() }
    }).collect::<Vec<_>>();
    folders.sort_by_key(|folder| mailbox_sort_key(&folder.name, &folder.role));
    // RFC 5819 permits omitted STATUS data for unexpected lookup failures.
    // Preserve unknown counts and make the partial response diagnosable.
    if folders.iter().any(|folder| !folder.counts_known) {
        crate::perf::record("imap_list_status_partial", None, Duration::ZERO, true);
    }
    Ok(folders)
}

/// Large folders use IDLE as an invalidation signal instead of keeping the
/// whole folder's UID/FLAGS shadow. This owns a dedicated read-only session,
/// never the foreground SELECT. The normal worker reconciles any changes.
pub(super) fn watch_large_mailbox(
    mut session: ImapClientStd,
    mailbox: ImapMailbox<'static>,
    cancel: &AtomicBool,
    changed: &mut dyn FnMut(),
    healthy: &AtomicBool,
) -> Result<()> {
    let selected = session.examine(mailbox, Default::default())?;
    complete_imap_output(selected, "IDLE EXAMINE")?;
    session.stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut idle = ImapIdle::new(Arc::new(AtomicBool::new(false)),
        ImapIdleOptions { timeout: Some(Duration::from_secs(25 * 60)) });
    let mut buffer = [0u8; 8192];
    let mut tag;
    let mut input = None;
    let mut awaiting_reply = None;
    changed(); // reconcile the gap between the poll and EXAMINE
    while !cancel.load(Ordering::Acquire) {
        match idle.resume(&mut session.fragmentizer, input.take()) {
            ImapCoroutineState::Yielded(ImapIdleYield::WantsTag) => {
                tag = session.tags.generate();
                input = Some(tag.as_ref().as_bytes());
            }
            ImapCoroutineState::Yielded(ImapIdleYield::WantsWrite(bytes)) => {
                session.stream.write_all(&bytes)?;
                session.stream.flush()?;
                awaiting_reply = Some(Instant::now());
            }
            ImapCoroutineState::Yielded(ImapIdleYield::WantsRead) => {
                let count = loop {
                    if cancel.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    match Read::read(session.stream.as_mut(), &mut buffer) {
                        Ok(0) => bail!("IMAP IDLE connection closed"),
                        Ok(count) => {
                            awaiting_reply = None;
                            break Some(count);
                        }
                        Err(error) if matches!(
                            error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                        ) => {
                            if let Some(start) = awaiting_reply {
                                if start.elapsed() >= IDLE_OPEN_TIMEOUT {
                                    bail!("IMAP IDLE server did not acknowledge command");
                                }
                                // Wait for the continuation/tagged response
                                // before giving the coroutine a clock tick.
                                continue;
                            }
                            // No bytes read while idling: allow the protocol
                            // coroutine to renew IDLE at its own deadline.
                            break None;
                        }
                        Err(error) => return Err(error.into()),
                    }
                };
                input = count.map(|count| &buffer[..count]);
            }
            ImapCoroutineState::Yielded(ImapIdleYield::Event(_)) => {
                // Only reduce polling after the server delivers evidence
                // of a functioning watch. Silent servers still get STATUS.
                healthy.store(true, Ordering::Release);
                changed();
            }
            ImapCoroutineState::Complete(result) => {
                result.context("large IMAP mailbox IDLE")?;
                bail!("IMAP IDLE ended unexpectedly");
            }
        }
    }
    // A dedicated read-only connection can be closed immediately on cancel.
    Ok(())
}

impl ImapBackend {
    fn page_width(&self, exists: u32, limit: usize) -> usize {
        let limit = if limit == 0 { self.page_size } else { limit };
        if limit == 0 { exists as usize } else { limit.min(exists as usize) }
    }

    pub(super) fn verified_hint<'a>(
        &self,
        hint: Option<&'a MailboxSyncHint>,
        limit: usize,
    ) -> Option<(&'a MailboxSyncHint, SequenceSet)> {
        let hint = hint?;
        let CacheIdentity::ImapSynced { validity, modseq, exists, next, fingerprint } = &hint.identity else {
            return None;
        };
        if *modseq == 0 || hint.messages.is_empty()
            || hint.messages.len() != self.page_width(*exists, limit)
            || page_fingerprint(*validity, *next, &hint.messages) != Some(*fingerprint)
        {
            return None;
        }
        // Bound the SELECT/CHANGEDSINCE request even with unlimited page size.
        if hint.messages.len() > MAX_IDLE_SHADOW_MESSAGES {
            return None;
        }
        let text = hint.messages.iter()
            .map(|row| Self::uid_from_id(&row.id).map(|uid| uid.to_string()))
            .collect::<Result<Vec<_>>>().ok()?.join(",");
        Some((hint, text.as_str().try_into().ok()?))
    }

    pub(super) fn try_delta_page(
        &mut self,
        selected: &io_imap::rfc3501::select::ImapMailboxSelectData,
        hint: &MailboxSyncHint,
        sequence: SequenceSet,
        qresync: bool,
    ) -> Result<Option<MessagePage>> {
        let CacheIdentity::ImapSynced { validity, modseq, exists, next, .. } = &hint.identity else {
            return Ok(None);
        };
        // With UIDVALIDITY, UIDNEXT and EXISTS unchanged, no message could
        // have been created or expunged since the checkpoint. If membership
        // changes, use the normal sequence-window reconciliation instead.
        if selected.uid_validity.map(NonZeroU32::get) != Some(*validity)
            || selected.uid_next.map(NonZeroU32::get) != Some(*next)
            || selected.exists != Some(*exists)
            || selected.no_mod_seq
            || selected.highest_mod_seq.is_none_or(|current| current < *modseq)
            || !selected.vanished_earlier.is_empty()
        {
            return Ok(None);
        }
        let mut messages = hint.messages.clone();
        let mut flags = HashMap::new();
        if qresync {
            for change in &selected.changed {
                let Some((uid, value)) = uid_flags(change.items.as_ref()) else { return Ok(None) };
                if flags.insert(uid, value).is_some() {
                    return Ok(None);
                }
            }
        } else if selected.highest_mod_seq != Some(*modseq) {
            let since = NonZeroU64::new(*modseq).context("invalid IMAP modification sequence")?;
            let result = self.session()?.fetch(
                sequence,
                vec![MessageDataItemName::Uid, MessageDataItemName::Flags].into(),
                ImapMessageFetchOptions {
                    uid: true,
                    modifiers: vec![FetchModifier::ChangedSince(since)],
                },
            )?;
            let fetched = complete_imap_output(result, "CONDSTORE FETCH")?;
            for items in fetched.values() {
                let Some((uid, value)) = uid_flags(items.as_ref()) else { return Ok(None) };
                if flags.insert(uid, value).is_some() {
                    return Ok(None);
                }
            }
        }
        for row in &mut messages {
            if let Some(value) = flags.remove(&Self::uid_from_id(&row.id)?) {
                row.flags = value;
            }
        }
        if !flags.is_empty() {
            return Ok(None);
        }
        messages.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| b.id.cmp(&a.id)));
        let len = messages.len();
        Ok(Some(MessagePage { messages, offset: 0, next_offset: len, has_more: len < *exists as usize }))
    }

    pub(super) fn remember_page(
        &mut self,
        selected: &io_imap::rfc3501::select::ImapMailboxSelectData,
        page: &MessagePage,
    ) {
        if selected.no_mod_seq { return; }
        let (Some(validity), Some(modseq), Some(exists), Some(next)) = (
            selected.uid_validity.map(NonZeroU32::get),
            selected.highest_mod_seq.filter(|value| *value > 0),
            selected.exists,
            selected.uid_next.map(NonZeroU32::get),
        ) else { return };
        if let Some(fingerprint) = page_fingerprint(validity, next, &page.messages) {
            self.page_checkpoint = Some(CacheIdentity::ImapSynced {
                validity, modseq, exists, next, fingerprint,
            });
        }
    }
}
