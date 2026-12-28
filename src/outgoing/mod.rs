pub mod drafts;
pub(crate) mod outbox;
mod sendmail;
mod smtp;
mod wire;

use anyhow::Result;

use crate::config::AccountConfig;
use crate::model::OutgoingMessage;

pub use sendmail::SendmailSender;
pub use smtp::{SmtpAuth, SmtpSender, SmtpSource};
pub use wire::{
    FORWARD_SEPARATOR, InlineForwardParts, ReplyAudience, ReplyRecipients, build_draft,
    build_outgoing, forward_attribution, forward_html, forward_subject, inline_forward_body,
    inline_forward_parts, reply_recipients, reply_subject, send_warnings, validate_recipients,
};
pub(crate) use wire::{autocrypt_plan, prepare_graph_wire, prepare_wire, recipient_addresses, validate_wire};

#[derive(Debug, Clone)]
pub struct SendReceipt {
    /// Exact RFC 5322 bytes accepted by the SMTP relay. Reuse these bytes for
    /// the Sent copy so the server-side copy has the same Message-ID and body.
    pub raw_message: Vec<u8>,
    /// Short status token returned by the relay (for example `2.0.0`).
    pub smtp_status: String,
    /// Gmail stores SMTP-submitted messages in Sent itself; most generic SMTP
    /// relays do not. This lets the worker avoid creating a duplicate there.
    pub server_files_sent_copy: bool,
}

pub trait MailSender: Send {
    fn send(&mut self, message: &OutgoingMessage) -> Result<SendReceipt>;
}

/// Resolve the visible From address consistently with SMTP's fallback.
/// If `from` is omitted, SMTP uses the decoded outgoing URI username; the
/// Drafts builder must use the same identity instead of an empty string.
/// IMAP username is a last resort for transports with non-address logins.
#[must_use]
pub fn sender_from_account(account: &AccountConfig) -> String {
    if let Some(from) = account
        .from
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        // Respect explicit configuration, including an invalid value: it must
        // produce an actionable error, not silently send as another identity.
        return from.to_owned();
    }
    // The visible From identity is independent of IMAP/SMTP authentication.
    if let Some(email) = account
        .email
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        return email.to_owned();
    }
    if let Some(outgoing) = account.outgoing.as_deref()
        && let Ok(smtp) = SmtpSource::parse(outgoing)
        && smtp.username.parse::<lettre::message::Mailbox>().is_ok()
    {
        return smtp.username;
    }
    if let Ok(jmap) = crate::backend::JmapSource::parse(&account.source)
        && jmap.username().parse::<lettre::message::Mailbox>().is_ok()
    {
        return jmap.username().to_owned();
    }
    if let Ok(imap) = crate::backend::ImapSource::parse(&account.source)
        && imap.username.parse::<lettre::message::Mailbox>().is_ok()
    {
        return imap.username;
    }
    String::new()
}

pub fn from_account(account: &AccountConfig) -> Result<Option<Box<dyn MailSender>>> {
    let Some(source) = account.outgoing.as_deref() else {
        return Ok(None);
    };
    if source == "graph" {
        anyhow::ensure!(account.source == "graph", "outgoing = graph requires a Graph account");
        return Ok(None);
    }
    if source == "jmap" {
        anyhow::ensure!(
            crate::backend::JmapSource::supports(&account.source),
            "outgoing = jmap requires a JMAP incoming source"
        );
        // Native sending uses the existing foreground backend and session.
        return Ok(None);
    }
    if let Some(sender) = SendmailSender::from_outgoing(source)? {
        return Ok(Some(Box::new(sender)));
    }
    let source = SmtpSource::parse(source)?.with_account_oauth(account)?;
    Ok(Some(Box::new(SmtpSender::new(
        source,
        account.outgoing_cred_cmd.clone(),
    ))))
}

/// Explicit per-account copy-to policy. None uses legacy provider detection;
/// Some(empty) skips any APPEND; nonempty names are exact mailbox targets.
#[must_use]
pub fn sent_copy_targets(setting: Option<&str>) -> Option<Vec<String>> {
    setting.and_then(|value| {
        let value = value.trim();
        if value.eq_ignore_ascii_case("auto") {
            return None;
        }
        if value.is_empty() || value.eq_ignore_ascii_case("none") {
            return Some(Vec::new());
        }
        let mut folders = Vec::<String>::new();
        for target in value
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            if !folders.iter().any(|name| name == target) {
                folders.push(target.to_owned());
            }
        }
        Some(folders)
    })
}

#[cfg(test)]
mod sender_tests;
