//! Typed outgoing MIME construction and reply address policy. This module does
//! no network I/O, so its wire-format tests can run without a mail account.
use std::collections::HashSet;

use anyhow::{Context, Result, anyhow, bail};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use lettre::Message;
use lettre::message::{
    Attachment, Mailbox, Mailboxes, MultiPart, SinglePart,
    header::{ContentType, HeaderName, HeaderValue},
};
use mail_parser::MessageParser;

use crate::model::OutgoingMessage;

pub const FORWARD_SEPARATOR: &str = "---------- Forwarded message ---------";

/// Autocomplete leaves a `, ` after the last completed contact so another
/// recipient can be entered immediately. That separator is UI state, not an
/// empty mailbox: omit just that one trailing comma when parsing for delivery.
/// Keep all other separators intact so malformed lists still fail closed.
fn parse_recipient_list(value: &str, label: &str) -> Result<Mailboxes> {
    let trimmed = value.trim();
    let trimmed = trimmed.strip_suffix(',').unwrap_or(trimmed).trim_end();
    if trimmed.is_empty() || trimmed.ends_with(',') {
        bail!("invalid {label} recipient list: enter a complete email address");
    }
    trimmed
        .parse()
        .with_context(|| format!("invalid {label} recipient list"))
}

pub(crate) fn recipient_addresses(to: &str, cc: &str, bcc: &str) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for (label, value) in [("To", to), ("Cc", cc), ("Bcc", bcc)] {
        if value.trim().is_empty() {
            continue;
        }
        for mailbox in parse_recipient_list(value, label)? {
            let address = mailbox.email.to_string();
            if !result.contains(&address) {
                result.push(address);
            }
        }
    }
    Ok(result)
}

/// Restrict interactive outgoing recipients to fully qualified public mail domains.
/// A syntactically valid but misspelled local part cannot be detected without
/// confirming with the recipient. Never silently rewrite an address.
pub fn validate_recipients(to: &str, cc: &str, bcc: &str) -> Result<()> {
    let mut count = 0;
    for (label, value) in [("To", to), ("Cc", cc), ("Bcc", bcc)] {
        if value.trim().is_empty() {
            continue;
        }
        let mailboxes = parse_recipient_list(value, label)?;
        for mailbox in mailboxes {
            let email = mailbox.email.to_string();
            let (_, domain) = email
                .rsplit_once('@')
                .ok_or_else(|| anyhow!("invalid {label} address {email:?}"))?;
            let labels: Vec<_> = domain.split('.').collect();
            // A single-label host can be valid on private SMTP installations,
            // but accepting it by default lets typos such as @gmail reach Send.
            if labels.len() < 2
                || labels.iter().any(|part| {
                    part.is_empty()
                        || part.starts_with('-')
                        || part.ends_with('-')
                        || !part
                            .bytes()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
                })
                || labels.last().is_some_and(|tld| {
                    tld.len() < 2 || !tld.bytes().all(|c| c.is_ascii_alphabetic())
                })
            {
                bail!(
                    "{label} recipient {email:?} has an incomplete or invalid domain (e.g. use gmail.com, not gmail)"
                );
            }
            count += 1;
        }
    }
    if count == 0 {
        bail!("outgoing email has no To, Cc, or Bcc recipient");
    }
    Ok(())
}

fn sender_message_id_domain(from: &Mailbox) -> String {
    // Keep the sender's domain, not the machine's local hostname. A single
    // generated ID must be reused for both SMTP and the Sent folder copy.
    from.email.to_string().rsplit_once('@').map_or_else(
        || "localhost".to_owned(),
        |(_, domain)| domain.to_ascii_lowercase(),
    )
}

fn new_outgoing_message_id(domain: &str) -> Result<String> {
    // Opaque 128-bit CSPRNG token: no client name, timestamp, PID, or host name.
    // Refuse to send rather than silently falling back to a predictable ID.
    let mut random = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| anyhow!("secure randomness is unavailable for Message-ID"))?;
    Ok(format!("<{:032x}@{domain}>", u128::from_be_bytes(random)))
}

/// Inline forward: preserve MIME alternatives and the
/// original attachments, rather than sending the entire mail as forwarded.eml.
#[derive(Debug, Clone)]
pub struct InlineForwardParts {
    pub plain: String,
    pub html: Option<String>,
    pub attachments: Vec<crate::model::OutgoingAttachment>,
}

/// Text/HTML alternatives without extracting potentially huge attachments.
/// The untouched original MIME is kept for the actual forwarded message.
pub fn inline_forward_body(raw: &[u8]) -> Result<InlineForwardParts> {
    forward_body(raw, "cannot parse original message for forwarding")
}

fn forward_body(raw: &[u8], parse_error: &'static str) -> Result<InlineForwardParts> {
    use mail_parser::PartKind;
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| anyhow!(parse_error))?;
    let plain = message.text_body().find_map(|part| match part.kind() {
        PartKind::Text => part.text().map(|text| text.into_owned()),
        _ => None,
    });
    let html = message.html_body().find_map(|part| match part.kind() {
        PartKind::Html => part.text().map(|text| text.into_owned()),
        _ => None,
    });
    let plain = plain
        .or_else(|| html.as_deref().map(mail_parser::html_to_text))
        .unwrap_or_default();
    Ok(InlineForwardParts {
        plain,
        html,
        attachments: Vec::new(),
    })
}

pub fn inline_forward_parts(raw: &[u8]) -> Result<InlineForwardParts> {
    let mut parts = forward_body(raw, "cannot parse original message for inline forwarding")?;
    parts.attachments = crate::mail::extract_attachments(raw)?;
    Ok(parts)
}

/// Produce a Gmail-like attribution from the original RFC 5322 headers.
/// Bcc is excluded even if present in a Sent copy: forwarding it would reveal
/// private recipients to a new audience.
pub fn forward_attribution(raw: &[u8]) -> Result<String> {
    let summary = crate::mail::parse_summary(
        crate::model::MessageId("forward-attribution".into()),
        raw,
        raw.len() as u64,
        crate::model::MessageFlags::empty(),
    )?;
    let sender = if summary.from_name.is_empty() {
        std::borrow::Cow::Borrowed(summary.from_address.as_str())
    } else {
        std::borrow::Cow::Owned(format!("{} <{}>", summary.from_name, summary.from_address))
    };
    let date = chrono::DateTime::<chrono::Utc>::from_timestamp(summary.timestamp, 0)
        .map(|date| {
            date.with_timezone(&chrono::Local)
                .format("%a, %b %-d, %Y at %-I:%M %p")
                .to_string()
        })
        .unwrap_or_else(|| "unknown".to_owned());
    let mut header = format!(
        "{FORWARD_SEPARATOR}\nFrom: {sender}\nDate: {date}\nSubject: {}\n",
        summary.subject
    );
    if !summary.to.is_empty() {
        header.push_str(&format!("To: {}\n", summary.to));
    }
    if !summary.cc.is_empty() {
        header.push_str(&format!("Cc: {}\n", summary.cc));
    }
    Ok(header)
}

/// Insert forward attribution *inside* the original HTML document so that
/// CSS, inline layout, and image links are retained for recipients.
#[must_use]
pub fn forward_html(html: &str, attribution: &str, personal_note: &str) -> String {
    fn escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }
    let block = format!(
        "<div style=\"font-family:sans-serif\">{}<hr><div style=\"white-space:pre-wrap\">{}</div></div>",
        escape(personal_note),
        escape(attribution)
    );
    let lower = html.to_ascii_lowercase();
    if let Some(open) = lower.find("<body")
        && let Some(end) = lower[open..].find('>')
    {
        let pos = open + end + 1;
        return format!("{}{}{}", &html[..pos], block, &html[pos..]);
    }
    format!("<html><body>{block}{html}</body></html>")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReplyAudience {
    Sender,
    All,
    List,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyRecipients {
    pub to: String,
    pub cc: String,
}

#[must_use]
pub fn reply_subject(subject: &str) -> String {
    let subject = subject.trim();
    if subject
        .get(..3)
        .is_some_and(|s| s.eq_ignore_ascii_case("re:"))
    {
        subject.to_owned()
    } else {
        format!("Re: {subject}")
    }
}

#[must_use]
pub fn forward_subject(subject: &str) -> String {
    let subject = subject.trim();
    if subject
        .get(..4)
        .is_some_and(|s| s.eq_ignore_ascii_case("fwd:"))
    {
        subject.to_owned()
    } else {
        format!("Fwd: {subject}")
    }
}

/// Route replies using actual RFC mailbox addresses, not string splitting.
/// Self addresses and duplicates are removed from Reply All. A list reply is
/// strict: a missing List-Post is an error, never a silent Reply All fallback.
pub fn reply_recipients(
    raw: &[u8],
    audience: ReplyAudience,
    own: &[String],
) -> Result<ReplyRecipients> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| anyhow!("cannot parse original message for reply recipients"))?;
    let own: HashSet<String> = own.iter().map(|a| a.to_ascii_lowercase()).collect();
    let mut seen = HashSet::new();
    let mut to = Vec::new();
    let mut cc = Vec::new();

    if audience == ReplyAudience::List {
        let header = unfold_header(raw, "list-post")
            .ok_or_else(|| anyhow!("message has no List-Post header"))?;
        if header.trim().eq_ignore_ascii_case("no") {
            bail!("mailing list does not permit list replies");
        }
        let start = header
            .to_ascii_lowercase()
            .find("mailto:")
            .ok_or_else(|| anyhow!("List-Post does not contain a mailto URI"))?;
        let after = &header[start + "mailto:".len()..];
        let address = after.split(['?', '>', ',', ' ']).next().unwrap_or("");
        let decoded = percent_encoding::percent_decode_str(address)
            .decode_utf8()
            .context("decoding List-Post address")?;
        let mailbox: Mailbox = decoded.parse().context("invalid List-Post address")?;
        let value = mailbox.email.to_string();
        if !seen.insert(value.to_ascii_lowercase()) {
            bail!("List-Post points to your own address");
        }
        return Ok(ReplyRecipients {
            to: value,
            cc: String::new(),
        });
    }

    // Reply-To takes precedence over From. Both can legally have many
    // mailboxes; preserve their order while discarding our own identities.
    let primary = message.reply_to().or_else(|| message.from());
    if let Some(addresses) = primary {
        for mailbox in addresses.mailboxes() {
            if let Some(address) = mailbox.address() {
                // Reply-Sender is allowed to address yourself. Reply-All
                // excludes local identities to avoid echoing the thread back
                // to the account that sent the original message.
                if audience != ReplyAudience::All || !own.contains(&address.to_ascii_lowercase()) {
                    let mut name = mailbox.name().unwrap_or_default().trim();
                    // A bare Reply-To for the same address need not erase the
                    // display name supplied by From. Never borrow a name for
                    // a different routing address.
                    let fallback = if name.is_empty() {
                        message.from().and_then(|from| {
                            from.mailboxes().find_map(|sender| {
                                if sender
                                    .address()?
                                    .trim()
                                    .eq_ignore_ascii_case(address.trim())
                                {
                                    sender.name().map(str::to_owned)
                                } else {
                                    None
                                }
                            })
                        })
                    } else {
                        None
                    };
                    if let Some(fallback) = fallback.as_deref() {
                        name = fallback.trim();
                    }
                    push_unique(&mut to, &mut seen, address, name);
                }
            }
        }
    }
    if audience == ReplyAudience::All {
        for addresses in [message.to(), message.cc()].into_iter().flatten() {
            for mailbox in addresses.mailboxes() {
                if let Some(address) = mailbox.address() {
                    if own.contains(&address.to_ascii_lowercase()) {
                        continue;
                    }
                    if to.is_empty() {
                        push_unique(
                            &mut to,
                            &mut seen,
                            address,
                            mailbox.name().unwrap_or_default(),
                        );
                    } else {
                        push_unique(
                            &mut cc,
                            &mut seen,
                            address,
                            mailbox.name().unwrap_or_default(),
                        );
                    }
                }
            }
        }
    }
    if to.is_empty() {
        bail!("no valid non-self recipients for reply");
    }
    Ok(ReplyRecipients {
        to: to.join(", "),
        cc: cc.join(", "),
    })
}

fn push_unique(out: &mut Vec<String>, seen: &mut HashSet<String>, address: &str, name: &str) {
    let key = address.trim().to_ascii_lowercase();
    if !key.is_empty() && seen.insert(key) {
        out.push(
            crate::contacts::Contact {
                name: name.trim().to_owned(),
                email: address.trim().to_owned(),
                saved: false,
                favorite: false,
            }
            .display(),
        );
    }
}

/// Read only the header block and unfold continuation lines. Used solely for
/// List-Post, which mail-parser does not expose as a typed convenience field.
fn unfold_header(raw: &[u8], target: &str) -> Option<String> {
    let mut found = None::<String>;
    for line in String::from_utf8_lossy(raw).lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(value) = found.as_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case(target) {
                found = Some(value.trim().to_owned());
            } else if found.is_some() {
                break;
            }
        }
    }
    found
}

#[must_use]
pub fn send_warnings(message: &OutgoingMessage) -> Vec<&'static str> {
    let mut result = Vec::new();
    if message.subject.trim().is_empty() {
        result.push("Subject is empty");
    }
    let mentions_attachment = message.body.to_ascii_lowercase().contains("attach");
    if mentions_attachment && message.attachments.is_empty() {
        result.push("Body mentions an attachment, but none is attached");
    }
    result
}

/// Build the complete outgoing wire message without network I/O. `Message`'s
/// envelope retains Bcc while its formatted() output strips it by default.
/// No headers may be injected by arbitrary user text.
pub fn build_outgoing(message: &OutgoingMessage, default_from: &str) -> Result<Message> {
    let from_value = if message.from.trim().is_empty() {
        default_from
    } else {
        &message.from
    };
    let from: Mailbox = from_value.parse().context("invalid From mailbox")?;
    validate_recipients(&message.to, &message.cc, &message.bcc)?;
    let message_id = new_outgoing_message_id(&sender_message_id_domain(&from))?;
    let mut builder = Message::builder()
        .from(from)
        .message_id(Some(message_id))
        .subject(message.subject.clone());
    let mut recipients = 0usize;
    for (value, kind) in [(&message.to, 0), (&message.cc, 1), (&message.bcc, 2)] {
        if value.trim().is_empty() {
            continue;
        }
        let label = match kind {
            0 => "To",
            1 => "Cc",
            _ => "Bcc",
        };
        let mailboxes = parse_recipient_list(value, label)?;
        for mailbox in mailboxes {
            recipients += 1;
            builder = match kind {
                0 => builder.to(mailbox),
                1 => builder.cc(mailbox),
                _ => builder.bcc(mailbox),
            };
        }
    }
    if recipients == 0 {
        bail!("outgoing email has no To, Cc, or Bcc recipient");
    }

    if let Some(id) = message.in_reply_to.as_deref() {
        builder = builder.in_reply_to(format!("<{}>", normalized_message_id(id)?));
    }
    let mut refs = Vec::new();
    for id in message.references.iter() {
        let normalized = normalized_message_id(id)?;
        if !refs.contains(&normalized) {
            refs.push(normalized);
        }
    }
    if !refs.is_empty() {
        builder = builder.references(
            refs.iter()
                .map(|id| format!("<{id}>"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    for (name, value) in &message.custom_headers {
        let lower = name.to_ascii_lowercase();
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || [
                "from",
                "to",
                "cc",
                "bcc",
                "subject",
                "date",
                "message-id",
                "in-reply-to",
                "references",
                "mime-version",
                "content-type",
                "content-transfer-encoding",
                "return-path",
                "autocrypt",
                "autocrypt-gossip",
            ]
            .contains(&lower.as_str())
        {
            bail!("reserved or invalid custom header {name:?}");
        }
        if value.contains('\r') || value.contains('\n') {
            bail!("newlines forbidden in custom header {name:?}");
        }
        let name =
            HeaderName::new_from_ascii(name.clone()).context("invalid custom header name")?;
        builder = builder.raw_header(HeaderValue::new(name, value.clone()));
    }

    if message.attachments.is_empty() && message.html_body.is_none() {
        // A single MIME text part declares UTF-8 and MIME-Version: 1.0.
        // A bare .body() only sets Content-Transfer-Encoding and leaves the
        // charset unspecified (US-ASCII by default). No HTML is generated.
        return builder
            .singlepart(SinglePart::plain(message.body.clone()))
            .context("building plain outgoing message");
    }
    let mut body = if let Some(html) = message.html_body.as_ref() {
        let alternative = MultiPart::alternative()
            .singlepart(SinglePart::plain(message.body.clone()))
            .singlepart(SinglePart::html(html.clone()));
        MultiPart::mixed().multipart(alternative)
    } else {
        MultiPart::mixed().singlepart(SinglePart::plain(message.body.clone()))
    };
    for file in &message.attachments {
        if file.filename.is_empty()
            || (file.filename.contains('\r') || file.filename.contains('\n'))
        {
            bail!("invalid attachment filename");
        }
        let content_type = ContentType::parse(&file.content_type)
            .with_context(|| format!("invalid attachment MIME type {:?}", file.content_type))?;
        body = body.singlepart(
            Attachment::new(file.filename.clone()).body(file.data.clone(), content_type),
        );
    }
    builder
        .multipart(body)
        .context("building multipart outgoing message")
}

// Visible OpenPGP recipient IDs can reveal blind recipients to the other
// recipients. Until isolated Bcc copies are implemented, fail closed.
fn validate_bcc_privacy(config: &crate::openpgp::OpenPgpConfig, bcc: &str) -> Result<()> {
    anyhow::ensure!(config.hide_recipient_ids || bcc.trim().is_empty(),
        "OpenPGP recipient ID visibility with Bcc is unsupported; enable hide_recipient_ids");
    Ok(())
}

/// Small envelope-only preview; no attachment reads, crypto or network I/O.
pub(crate) fn autocrypt_plan(
    config: &crate::openpgp::OpenPgpConfig,
    from: &str,
    to: &str,
    cc: &str,
    bcc: &str,
) -> Result<crate::openpgp::autocrypt::Plan> {
    validate_bcc_privacy(config, bcc)?;
    let sender: Mailbox = from.parse().context("invalid From mailbox")?;
    let mut recipients = Vec::new();
    for (label, value) in [("To", to), ("Cc", cc), ("Bcc", bcc)] {
        if !value.trim().is_empty() {
            recipients.extend(
                parse_recipient_list(value, label)?
                    .into_iter()
                    .map(|m| m.email),
            );
        }
    }
    let envelope = lettre::address::Envelope::new(Some(sender.email), recipients)?;
    crate::openpgp::autocrypt::plan(config, &envelope)
}

/// Validate the full envelope, including the pinned keys for every recipient,
/// without invoking GnuPG on the UI thread.
pub(crate) fn validate_wire(message: &mut OutgoingMessage, default_from: &str) -> Result<()> {
    let email = build_outgoing(message, default_from)?;
    if let Some(config) = &mut message.openpgp {
        validate_bcc_privacy(config, &message.bcc)?;
        if config.autocrypt_enabled() {
            let current = crate::openpgp::autocrypt::plan(config, email.envelope())?;
            config.snapshot = Some(crate::openpgp::autocrypt::checked_plan(config, current)?);
        } else {
            config.recipient_keys(email.envelope())?;
        }
    }
    Ok(())
}

/// The only wire preparation path used by SMTP, sendmail and JMAP submission.
pub(crate) fn prepare_wire(
    message: &OutgoingMessage,
    default_from: &str,
) -> Result<(Message, Vec<u8>)> {
    let email = build_outgoing(message, default_from)?;
    let mut raw = email.formatted();
    if let Some(config) = &message.openpgp {
        validate_bcc_privacy(config, &message.bcc)?;
        raw = if config.autocrypt_enabled() {
            crate::openpgp::autocrypt::prepare(&raw, email.envelope(), config)?
        } else {
            crate::openpgp::encrypt(&raw, email.envelope(), config)?
        };
    }
    Ok((email, raw))
}

/// Graph MIME submission derives the envelope from the MIME headers. Put Bcc
/// on the outer submission only; never into the encrypted inner body.
pub(crate) fn prepare_graph_wire(message: &OutgoingMessage, default_from: &str) -> Result<Vec<u8>> {
    let (_, raw) = prepare_wire(message, default_from)?;
    if message.bcc.trim().is_empty() { return Ok(raw); }
    let recipients = parse_recipient_list(&message.bcc, "Bcc")?;
    let addresses = recipients.into_iter().map(|mailbox| mailbox.email.to_string()).collect::<Vec<_>>();
    let mut submission = format!("Bcc: {}\r\n", addresses.join(",\r\n ")).into_bytes();
    submission.extend_from_slice(&raw);
    Ok(submission)
}

/// Construct an unsent RFC 5322 message for the user's Drafts folder.
/// Unlike SMTP mail, a draft can have incomplete/empty recipients. Lettre
/// requires an SMTP envelope recipient, so we use the sender ONLY in a
/// temporary builder and remove that placeholder To header before APPEND.
/// The original To/Cc/Bcc strings are stored exclusively in the saved draft.
/// The returned bytes must never be submitted to SMTP directly.
pub fn build_draft(message: &OutgoingMessage, default_from: &str) -> Result<Vec<u8>> {
    anyhow::ensure!(
        message.openpgp.is_none(),
        "OpenPGP drafts must remain local"
    );
    let sender = if message.from.trim().is_empty() {
        default_from
    } else {
        &message.from
    };
    if sender.trim().is_empty() {
        bail!(
            "no draft sender available; add `from = \"you@example.com\"` to this account in config.toml"
        );
    }
    let mailbox: Mailbox = sender
        .parse()
        .context("invalid draft sender (check this account's `from` address in config.toml)")?;
    let mut staged = message.clone();
    staged.to = mailbox.email.to_string();
    staged.cc.clear();
    staged.bcc.clear();
    let raw = build_outgoing(&staged, default_from)?.formatted();
    let separator = b"\r\n\r\n";
    let split = raw
        .windows(separator.len())
        .position(|part| part == separator)
        .ok_or_else(|| anyhow!("MIME message has no header/body boundary"))?;
    let header = std::str::from_utf8(&raw[..split]).context("invalid MIME header text")?;
    let mut output = Vec::with_capacity(raw.len() + 256);
    let mut skip_to = false;
    for line in header.split("\r\n") {
        if line.starts_with(' ') || line.starts_with('\t') {
            if skip_to {
                continue;
            }
        } else {
            skip_to = line
                .get(..3)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("to:"));
            if skip_to {
                continue;
            }
        }
        output.extend_from_slice(line.as_bytes());
        output.extend_from_slice(b"\r\n");
    }
    for (name, value) in [
        ("To", &message.to),
        ("Cc", &message.cc),
        ("Bcc", &message.bcc),
    ] {
        if value.is_empty() {
            continue;
        }
        // A partially typed address may be saved, but not a header injection.
        if value.contains('\r') || value.contains('\n') || value.contains('\0') {
            bail!("invalid newline/control in draft {name} field");
        }
        output.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    output.extend_from_slice(b"X-Unsent: 1\r\n\r\n");
    output.extend_from_slice(&raw[split + separator.len()..]);
    Ok(output)
}

fn normalized_message_id(id: &str) -> Result<String> {
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    if id.is_empty()
        || !id.contains('@')
        || id
            .chars()
            .any(|ch| ch.is_whitespace() || ch == '<' || ch == '>')
    {
        bail!("invalid message-id in outgoing thread headers");
    }
    Ok(id.to_owned())
}

#[cfg(test)]
mod draft_tests;
