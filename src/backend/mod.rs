mod error;
mod graph;
mod imap;
mod jmap;
mod maildir;
mod notifications;
mod pop3;
pub use notifications::{InboxCheck, InboxCheckpoint};
pub(crate) mod search;

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anyhow::{Result, anyhow};

use crate::config::AccountConfig;
use crate::model::{Capabilities, Mailbox, MailboxRole, MessageBody, MessageId, MessagePage, MessageSummary};

pub use error::{BackendError, ErrorKind};
pub(crate) use error::{classify, legacy_kind};
pub use graph::GraphBackend;
pub use imap::{ImapBackend, ImapSource};
pub use jmap::{JmapBackend, JmapSource};
pub use maildir::MaildirBackend;
pub use pop3::{Pop3Backend, Pop3Source};

pub(crate) fn mailbox_sort_key(name: &str, role: &MailboxRole) -> (u8, String) {
    let weight = match role {
        MailboxRole::Inbox => 0,
        MailboxRole::Sent => 1,
        MailboxRole::Drafts => 2,
        MailboxRole::Archive => 3,
        MailboxRole::Trash => 4,
        MailboxRole::Junk => 5,
        MailboxRole::Other => 6,
    };
    (weight, name.to_ascii_lowercase())
}

/// Server-confirmed identities needed to reverse a move. No body copies or
/// Message-ID/header matching: duplicate Message-IDs are legal.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum MoveUndo {
    Imap {
        source: String,
        destination: String,
        source_validity: u32,
        destination_ids: Vec<MessageId>,
    },
    GmailArchive {
        source: String,
        destination: String,
        source_validity: u32,
        global_ids: Vec<u64>,
        #[serde(default)]
        undone: bool,
    },
    /// Gmail special-folder moves need global message IDs plus the actual
    /// labels before and after the server operation.
    GmailSpecial {
        source: String,
        destination: String,
        source_validity: u32,
        destination_validity: u32,
        before: Vec<(u64, Vec<String>)>,
        after: Vec<(u64, Vec<String>)>,
        undone: bool,
    },
    Graph {
        account_id: String,
        source: String,
        destination: String,
        source_id: String,
        destination_id: String,
        messages: Vec<MessageId>,
    },
    Jmap {
        account_id: String,
        source: String,
        destination: String,
        source_id: String,
        destination_id: String,
        // True if destination membership existed before the move.
        messages: Vec<(MessageId, bool)>,
        #[serde(default)]
        undone: bool,
    },
}

impl MoveUndo {
    pub fn folders(&self) -> (&str, &str) {
        match self {
            Self::Imap {
                source,
                destination,
                ..
            }
            | Self::GmailArchive {
                source,
                destination,
                ..
            }
            | Self::GmailSpecial {
                source,
                destination,
                ..
            }
            | Self::Graph { source, destination, .. }
            | Self::Jmap {
                source,
                destination,
                ..
            } => (source, destination),
        }
    }
}

/// One scheme classifier for factories, cache policy and worker selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Imap,
    Jmap,
    Graph,
    Pop3,
    Maildir,
}

impl BackendKind {
    pub fn from_source(source: &str) -> Option<Self> {
        if source == "graph" {
            Some(Self::Graph)
        } else if source.starts_with("maildir://") {
            Some(Self::Maildir)
        } else if ImapSource::supports(source) {
            Some(Self::Imap)
        } else if JmapSource::supports(source) {
            Some(Self::Jmap)
        } else if Pop3Source::supports(source) {
            Some(Self::Pop3)
        } else {
            None
        }
    }
    pub fn persistent_remote_cache(self) -> bool {
        matches!(self, Self::Imap | Self::Jmap | Self::Graph)
    }
}

/// Construct a backend for an account. Credential commands are resolved by the
/// backend worker during connect(), never on the UI thread.
pub fn from_account(account: &AccountConfig) -> Result<Box<dyn MailBackend>> {
    let kind = BackendKind::from_source(&account.source);
    if kind == Some(BackendKind::Maildir) {
        return Ok(Box::new(MaildirBackend::new(maildir_path_from_source(
            &account.source,
        )?)));
    }

    if kind == Some(BackendKind::Graph) {
        return Ok(Box::new(GraphBackend::new(account)?));
    }
    if kind == Some(BackendKind::Jmap) {
        return Ok(Box::new(JmapBackend::new(
            JmapSource::parse(&account.source)?,
            account.source_cred_cmd.clone(),
            account,
        )?));
    }
    if kind == Some(BackendKind::Pop3) {
        let state_path = dirs::data_dir().map(|dir| {
            dir.join("jerc").join("pop3").join(format!(
                "{}.json",
                crate::cache::account_cache_stem(account)
            ))
        });
        return Ok(Box::new(Pop3Backend::new(
            Pop3Source::parse(&account.source)?,
            account.source_cred_cmd.clone(),
            state_path,
        )));
    }
    if kind == Some(BackendKind::Imap) {
        return Ok(Box::new(ImapBackend::new(
            ImapSource::parse(&account.source)?.with_account_oauth(account)?,
            account.source_cred_cmd.clone(),
            account.page_size.max(1),
        )));
    }

    Err(anyhow!(
        "unsupported backend scheme; currently implemented: graph, maildir://, imaps://, imap+starttls://, jmaps://, jmaps+bearer://, pop3s://, pop3+starttls://"
    ))
}

/// Convenience factory for callers that do not need an external credential
/// command. Tests and the direct Maildir CLI use this path.
pub fn from_source(source: &str) -> Result<Box<dyn MailBackend>> {
    let account = AccountConfig {
        name: "direct".to_owned(),
        source: source.to_owned(),
        email: None,
        imap_username: None,
        smtp_username: None,
        imap_host: None,
        smtp_host: None,
        send_delay_seconds: None,
                imap_port: None,
        smtp_port: None,
        default_mailbox: "INBOX".to_owned(),
        exclude_mailboxes: Vec::new(),
        source_cred_cmd: None,
        openpgp: None,
        from: None,
        signature: None,
        mailbox_signatures: Default::default(),
        outgoing: None,
        outgoing_cred_cmd: None,
        copy_to: None,
        oauth: None,
        page_size: 100,
    };
    from_account(&account)
}

pub fn maildir_path_from_source(source: &str) -> Result<PathBuf> {
    let Some(raw) = source.strip_prefix("maildir://") else {
        return Err(anyhow!("source is not a maildir:// URI"));
    };

    if raw == "~" {
        return dirs::home_dir().ok_or_else(|| anyhow!("cannot determine home directory"));
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return dirs::home_dir()
            .ok_or_else(|| anyhow!("cannot determine home directory"))
            .map(|home| home.join(rest));
    }
    Ok(PathBuf::from(raw))
}

/// Return a printable account source without ever exposing passwords, refresh
/// tokens, access tokens, client secrets, or OAuth query parameters.
#[must_use]
pub fn redact_source(source: &str) -> String {
    if source == "graph" {
        return source.to_owned();
    }
    if source.starts_with("maildir://") {
        return source.to_owned();
    }

    if JmapSource::supports(source) {
        return JmapSource::parse(source)
            .map_or_else(|_| "jmaps://<redacted>".into(), |parsed| parsed.redacted());
    }
    if Pop3Source::supports(source) {
        return Pop3Source::parse(source)
            .map_or_else(|_| "pop3s://<redacted>".into(), |parsed| parsed.redacted());
    }
    match ImapSource::parse(source) {
        Ok(parsed) => parsed.redacted(),
        Err(_) => source.split_once("://").map_or_else(
            || "<invalid source>".to_owned(),
            |(scheme, _)| format!("{scheme}://<redacted>"),
        ),
    }
}

/// Previously displayed remote summaries. Each backend must verify its
/// stable cache identity and synchronization checkpoint before reuse. This hint is
/// deliberately metadata-only: message bodies never cross the worker queue.
#[derive(Clone)]
pub struct MailboxSyncHint {
    pub identity: crate::model::CacheIdentity,
    pub uid_next: Option<u32>,
    pub messages: Vec<MessageSummary>,
}

impl std::fmt::Debug for MailboxSyncHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailboxSyncHint")
            .field("identity", &self.identity.generation())
            .field("uid_next", &self.uid_next)
            .field("cached_message_count", &self.messages.len())
            .finish()
    }
}

/// Native submission has already been accepted; filing failures are warnings,
/// not send failures. No raw message copy is needed by the worker.
#[derive(Debug)]
pub struct NativeSendReceipt {
    pub sent_mailbox: Option<String>,
    pub affected_mailboxes: Vec<String>,
    pub sent_copy_saved: bool,
    pub sent_copy_warning: Option<String>,
}

/// A temporary query view, not a canonical mailbox cache snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailboxView {
    Search(String),
    Threads,
    Thread(String),
}

impl MailboxView {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Search(_) => "Server search",
            Self::Threads => "Conversations",
            Self::Thread(_) => "Conversation",
        }
    }
}

/// Server-side attachment descriptor. Never contains credentials or a direct URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAttachment {
    pub identity: crate::model::CacheIdentity,
    pub blob_id: String,
    pub filename: String,
    pub content_type: String,
    /// Decoded size when known; IMAP may report a transfer-encoded upper bound.
    pub size: usize,
}

/// Explicit folder changes, never implicit message moves.
#[derive(Debug, Clone)]
pub enum MailboxEdit {
    Create(String),
    Rename { old: String, new: String },
    Delete(String),
}

impl MailboxEdit {
    pub(crate) fn source(&self) -> Option<&str> {
        match self {
            Self::Create(_) => None,
            Self::Rename { old, .. } => Some(old),
            Self::Delete(name) => Some(name),
        }
    }
}

pub trait MailBackend: Send {
    fn edit_mailbox(&mut self, _edit: &MailboxEdit) -> Result<()> {
        Err(anyhow!("mailbox editing is not supported by this backend"))
    }

    /// Release session-only state when a selected-folder watcher retires.
    fn release_idle_resources(&mut self) {}

    fn query_mailbox(
        &mut self,
        _name: &str,
        _view: &MailboxView,
        _offset: usize,
        _limit: usize,
    ) -> Result<MessagePage> {
        Err(anyhow!(
            "native mailbox queries are not supported by this backend"
        ))
    }
    /// Last successful query's membership hints for the requested cached IDs.
    /// These never populate the canonical cache with additional messages.
    fn cached_thread_memberships(
        &self,
        _ids: &[MessageId],
    ) -> std::collections::HashMap<MessageId, String> {
        std::collections::HashMap::new()
    }
    /// Metadata only. None selects the original MIME path.
    fn list_native_attachments(
        &mut self,
        _mailbox: &str,
        _id: &MessageId,
    ) -> Result<Option<Vec<RemoteAttachment>>> {
        Ok(None)
    }
    fn download_native_attachment_into(
        &mut self,
        _mailbox: &str,
        _attachment: &RemoteAttachment,
        _writer: &mut dyn Write,
    ) -> Result<()> {
        Err(anyhow!("native attachment retrieval is not supported"))
    }

    fn native_submission_label(&self) -> &'static str {
        "JMAP"
    }

    /// None means native submission was not selected or is not advertised.
    /// Errors must never trigger fallback: delivery may already have started.
    fn submit_message(
        &mut self,
        _message: &crate::model::OutgoingMessage,
        _sent_mailbox: Option<&str>,
        _copy_to: Option<&[String]>,
    ) -> Result<Option<NativeSendReceipt>> {
        Ok(None)
    }

    /// None is a positive pre-submission finding that delayed delivery is
    /// unsupported. Errors are never permission to send an email immediately.
    fn submit_delayed(&mut self, _message: &crate::model::OutgoingMessage,
        _sent_mailbox: Option<&str>, _copy_to: Option<&[String]>, _due_ms: u64) -> Result<Option<String>> {
        Ok(None)
    }

    /// True only when a server proves final delivery or cancellation, or
    /// positively acknowledges the requested cancellation.
    fn check_delayed(&mut self, _submission: &str, _cancel: bool) -> Result<bool> {
        Err(anyhow!("server-side scheduling unavailable"))
    }

    fn capabilities(&self) -> Capabilities;
    fn connect(&mut self) -> Result<()>;
    fn list_mailboxes(&mut self) -> Result<Vec<Mailbox>>;
    /// Watchers need only names/roles, not a full count snapshot.
    fn list_mailboxes_without_counts(&mut self) -> Result<Vec<Mailbox>> {
        self.list_mailboxes()
    }
    /// Dedicated read-only IDLE connection. Never runs on the interactive
    /// session. Backends without push support retain the existing poll path.
    fn watch_mailbox(
        &mut self,
        _name: &str,
        _cancel: &AtomicBool,
        _changed: &mut dyn FnMut(),
        _healthy: &AtomicBool,
    ) -> Result<()> {
        Err(anyhow!("Push watching is not supported by this backend"))
    }
    fn mailbox_status(&mut self, name: &str) -> Result<(usize, usize)>;
    /// A notification-only live observation; never infer arrival from a UI count.
    fn inbox_status(
        &mut self,
        name: &str,
        _previous: Option<&InboxCheckpoint>,
    ) -> Result<((usize, usize), InboxCheck)> {
        Ok((self.mailbox_status(name)?, InboxCheck::default()))
    }
    /// Optional native metadata/body excerpt for a proven arrival. Backends
    /// with no such projection retain their raw-MIME notification path.
    fn notification_preview(&mut self, _mailbox: &str, _id: &MessageId)
        -> Option<Result<(String, String, String)>> {
        None
    }
    /// Bounded raw MIME for a proven arrival. Implementations can stream to
    /// the smaller body limit instead of downloading a full export.
    fn notification_raw(&mut self, mailbox: &str, id: &MessageId) -> Result<Vec<u8>> {
        self.fetch_raw(mailbox, id)
    }
    /// UIDVALIDITY from the currently selected mailbox, if provided by IMAP.
    fn mailbox_uid_validity(&self, _name: &str) -> Option<u32> {
        None
    }
    fn mailbox_cache_identity(&self, name: &str) -> Option<crate::model::CacheIdentity> {
        self.mailbox_uid_validity(name)
            .map(crate::model::CacheIdentity::Imap)
    }
    /// JMAP push reports account-wide changes rather than a SELECTed folder.
    fn watch_is_account_wide(&self) -> bool {
        false
    }
    fn mailbox_uid_next(&self, _name: &str) -> Option<u32> {
        None
    }
    fn open_mailbox(&mut self, name: &str, offset: usize, limit: usize) -> Result<MessagePage>;
    /// Optional metadata-only optimization; Maildir and older backends use
    /// the regular open path without any protocol-specific coupling.
    fn open_mailbox_with_hint(
        &mut self,
        name: &str,
        offset: usize,
        limit: usize,
        _hint: Option<MailboxSyncHint>,
    ) -> Result<MessagePage> {
        self.open_mailbox(name, offset, limit)
    }
    fn fetch_body(&mut self, mailbox: &str, id: &MessageId) -> Result<MessageBody>;
    /// The size is a hint from a UIDVALIDITY-scoped summary, not a memory limit.
    fn fetch_body_sized(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        _size: Option<u64>,
    ) -> Result<MessageBody> {
        self.fetch_body(mailbox, id)
    }
    fn fetch_raw(&mut self, mailbox: &str, id: &MessageId) -> Result<Vec<u8>>;
    /// Optional separately preserved internet headers for providers that
    /// reconstruct MIME. Used only on explicit replies with no raw advertisement.
    fn fetch_autocrypt_headers(&mut self, _mailbox: &str, _id: &MessageId) -> Result<Option<String>> {
        Ok(None)
    }
    /// Stream a raw .eml export directly into a private temporary file, rather
    /// than retaining an arbitrarily large message in the process heap.
    fn export_raw_into(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        writer: &mut dyn Write,
    ) -> Result<()> {
        writer.write_all(&self.fetch_raw(mailbox, id)?)?;
        Ok(())
    }

    /// Append an already-built RFC 5322 message to a mailbox. Outgoing mail uses
    /// this for a Sent copy after the SMTP relay accepts the exact same bytes.
    fn append_message(&mut self, mailbox: &str, raw: &[u8], seen: bool) -> Result<()> {
        let _ = (mailbox, raw, seen);
        Err(anyhow!("backend does not support appending messages"))
    }
    /// Store an unsent message in Drafts. Backends should set the \Draft flag;
    /// this fallback preserves interoperability with simpler backends.
    fn append_draft(&mut self, mailbox: &str, raw: &[u8]) -> Result<()> {
        self.append_message(mailbox, raw, true)
    }
    fn set_seen(&mut self, mailbox: &str, id: &MessageId, seen: bool) -> Result<()>;
    /// Validate the original server identity before replaying a saved flag write.
    fn validate_flag_identity(
        &mut self,
        _mailbox: &str,
        _identity: &crate::model::CacheIdentity,
    ) -> Result<()> {
        Err(anyhow!("backend does not support durable colored flags"))
    }
    /// RFC 9979 flag color, not a provider folder or independent label.
    fn set_flag_color(
        &mut self,
        _mailbox: &str,
        _id: &MessageId,
        _color: Option<crate::model::FlagColor>,
    ) -> Result<()> {
        Err(anyhow!("backend does not support colored flags"))
    }
    /// Optional native batch. None means the caller must keep single writes.
    /// A successful reply contains one confirmation flag per requested ID.
    /// On error no individual success is assumed; Seen is idempotent.
    fn set_seen_batch(
        &mut self,
        _mailbox: &str,
        _ids: &[MessageId],
        _seen: bool,
    ) -> Option<Result<Vec<bool>>> {
        None
    }
    fn delete(&mut self, mailbox: &str, id: &MessageId) -> Result<()>;
    fn delete_many(&mut self, mailbox: &str, ids: &[MessageId]) -> Result<()> {
        for id in ids {
            self.delete(mailbox, id)?;
        }
        Ok(())
    }
    fn archive_many(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        self.move_many(source, destination, ids)
    }
    fn unarchive_many(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        self.move_many(source, destination, ids)
    }
    /// A backend may complete a move without being able to prove a safe inverse.
    fn move_many_with_undo(
        &mut self,
        source: &str,
        destination: &str,
        ids: &[MessageId],
    ) -> Result<Option<MoveUndo>> {
        self.move_many(source, destination, ids)?;
        Ok(None)
    }
    /// Explicit classifier feedback, not an implicit side effect of moving
    /// mail. The receipt reverses folder placement, not provider training.
    /// Providers without feedback support retain the ordinary move.
    fn report_spam_with_undo(
        &mut self, source: &str, destination: &str, ids: &[MessageId], _junk: bool,
    ) -> Result<Option<MoveUndo>> {
        self.move_many_with_undo(source, destination, ids)
    }

    fn archive_many_with_undo(
        &mut self,
        source: &str,
        destination: &str,
        ids: &[MessageId],
    ) -> Result<Option<MoveUndo>> {
        self.archive_many(source, destination, ids)?;
        Ok(None)
    }
    fn undo_move(&mut self, _receipt: &MoveUndo) -> Result<Option<MoveUndo>> {
        Err(anyhow!("this backend cannot safely undo a completed move"))
    }
    fn move_to(&mut self, source: &str, destination: &str, id: &MessageId) -> Result<()>;
    fn move_many(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        for id in ids {
            self.move_to(source, destination, id)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
