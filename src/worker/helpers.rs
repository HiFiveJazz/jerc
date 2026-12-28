//! Raw MIME, attachment download and message preview helpers.
use super::*;

pub(super) fn cached_compose_raw(
    mailbox: &str,
    id: &MessageId,
    cache: Option<&(PathBuf, CacheIdentity)>,
) -> anyhow::Result<Vec<u8>> {
    let (dir, generation) = cache.ok_or_else(|| anyhow::anyhow!("original MIME not cached"))?;
    let raw = (RawStore { dir: dir.clone() })
        .read(mailbox, generation, id)
        .ok_or_else(|| anyhow::anyhow!("original MIME not cached"))?;
    crate::perf::record("compose_raw_cache_hit", None, Duration::ZERO, true);
    Ok(raw)
}

/// A verified UIDVALIDITY-scoped raw MIME hit avoids IMAP entirely.
/// Cache misses still fetch the exact original bytes and persist them for
/// later forwards/attachment previews. All file I/O occurs on mail workers.
pub(super) fn fetch_raw_cached(
    backend: &mut dyn MailBackend,
    mailbox: &str,
    id: &MessageId,
    cache: Option<&(PathBuf, CacheIdentity)>,
) -> anyhow::Result<Vec<u8>> {
    if let Some((dir, validity)) = cache
        && let Some(raw) = (RawStore { dir: dir.clone() }).read(mailbox, validity, id)
    {
        crate::perf::record("compose_raw_cache_hit", None, Duration::ZERO, true);
        return Ok(raw);
    }
    crate::perf::record("compose_raw_cache_miss", None, Duration::ZERO, true);
    let raw = backend.fetch_raw(mailbox, id)?;
    if let Some((dir, validity)) = cache {
        let _ = (RawStore { dir: dir.clone() }).write(mailbox, validity, id, &raw);
    }
    Ok(raw)
}

pub(super) fn fetch_compose_raw(
    backend: &mut dyn MailBackend,
    connected: &mut bool,
    mailbox: &str,
    id: &MessageId,
    cache: Option<&(PathBuf, CacheIdentity)>,
) -> anyhow::Result<Vec<u8>> {
    if let Some((dir, validity)) = cache
        && let Some(raw) = (RawStore { dir: dir.clone() }).read(mailbox, validity, id)
    {
        crate::perf::record("compose_raw_cache_hit", None, Duration::ZERO, true);
        return Ok(raw);
    }
    if !*connected {
        backend.connect()?;
        *connected = true;
    }
    let raw = fetch_raw_cached(backend, mailbox, id, cache);
    if raw.is_err() {
        *connected = false;
    }
    raw
}

/// Use the fast body path first. Encrypted bodies may be decrypted by the
/// bounded background preview worker; decrypted plaintext remains memory-only.
pub(super) fn fetch_selected_body(
    backend: &mut dyn MailBackend,
    mailbox: &str,
    id: &MessageId,
    size_hint: Option<u64>,
    autocrypt: Option<&str>,
) -> anyhow::Result<MessageBody> {
    // For opted-in accounts, one raw fetch supplies both headers and body.
    // The normal optimized body path remains unchanged for everyone else.
    if let Some(identity) = autocrypt
        && size_hint.is_none_or(|size| size <= crate::mail::MAX_BODY_MESSAGE_BYTES as u64)
    {
        let raw = backend.fetch_raw(mailbox, id)?;
        return read_observed_body(id, &raw, Some(identity));
    }
    let body = backend.fetch_body_sized(mailbox, id, size_hint)?;
    if !body.openpgp && body.signature != crate::openpgp::Signature::Pending {
        return Ok(body);
    }
    let raw = backend.fetch_raw(mailbox, id)?;
    read_observed_body(id, &raw, autocrypt)
}

pub(super) fn learn_projected_autocrypt(
    backend: &mut dyn MailBackend,
    mailbox: &str,
    id: &MessageId,
    raw: &[u8],
    identity: Option<&str>,
) -> anyhow::Result<()> {
    if let Some(identity) = identity
        && crate::openpgp::autocrypt::header_observation(raw).is_none()
        && let Some(headers) = backend.fetch_autocrypt_headers(mailbox, id)?
    {
        crate::openpgp::autocrypt::observe(identity, headers.as_bytes())?;
    }
    Ok(())
}

fn read_observed_body(
    id: &MessageId,
    raw: &[u8],
    autocrypt: Option<&str>,
) -> anyhow::Result<MessageBody> {
    if let Some((inner, signature)) = crate::openpgp::decrypt_observed(raw, autocrypt)? {
        let mut body = crate::mail::parse_body_compact(id.clone(), &inner)?;
        anyhow::ensure!(!body.openpgp, "nested OpenPGP encryption is unsupported");
        crate::mail::restrict_decrypted_body(&mut body);
        body.signature = signature;
        Ok(body)
    } else if let Some((inner, signature)) = crate::openpgp::verify_signed(raw, autocrypt)? {
        let mut body = crate::mail::parse_body_compact(id.clone(), &inner)?;
        anyhow::ensure!(!body.openpgp, "nested OpenPGP encryption is unsupported");
        body.signature = signature;
        Ok(body)
    } else {
        crate::mail::parse_body_compact(id.clone(), raw)
    }
}

pub(super) fn reader_attachments(raw: &[u8]) -> anyhow::Result<Vec<OutgoingAttachment>> {
    if let Some(inner) = crate::openpgp::decrypt(raw)? {
        crate::mail::extract_attachments(&inner)
    } else {
        crate::mail::extract_attachments(raw)
    }
}

pub(super) fn attachment_event(
    backend: &mut dyn MailBackend,
    mailbox: &str,
    id: &MessageId,
    cache: Option<&(PathBuf, CacheIdentity)>,
    encrypted: bool,
) -> anyhow::Result<WorkerEventKind> {
    if let Some((dir, identity)) = cache
        && let Some(raw) = (RawStore { dir: dir.clone() }).read(mailbox, identity, id)
        && let Ok(attachments) = reader_attachments(&raw)
    {
        return Ok(WorkerEventKind::AttachmentsLoaded {
            mailbox: mailbox.to_owned(),
            id: id.clone(),
            attachments,
        });
    }
    if !encrypted
        && let Some(attachments) = backend.list_native_attachments(mailbox, id)?
        && !attachments.iter().any(|file| {
            file.content_type
                .eq_ignore_ascii_case("application/pgp-encrypted")
        })
    {
        return Ok(WorkerEventKind::RemoteAttachmentsListed {
            mailbox: mailbox.to_owned(),
            id: id.clone(),
            attachments,
        });
    }
    fetch_attachments(backend, mailbox, id, cache).map(|attachments| {
        WorkerEventKind::AttachmentsLoaded {
            mailbox: mailbox.to_owned(),
            id: id.clone(),
            attachments,
        }
    })
}

struct PreviewWriter(Vec<u8>);

impl std::io::Write for PreviewWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > (24usize * 1024 * 1024).saturating_sub(self.0.len()) {
            return Err(std::io::Error::other("attachment exceeds the preview limit; open or save it instead"));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn download_attachment_job(
    backend: &mut dyn MailBackend,
    mailbox: &str,
    job: RemoteAttachmentJob,
) -> anyhow::Result<RemoteAttachmentResult> {
    match job {
        RemoteAttachmentJob::Preview { index, file } => {
            anyhow::ensure!(
                file.size <= 24 * 1024 * 1024,
                "attachment exceeds the preview limit; open or save it instead"
            );
            let mut data = PreviewWriter(Vec::new());
            backend.download_native_attachment_into(mailbox, &file, &mut data)?;
            Ok(RemoteAttachmentResult::Preview {
                index,
                file: OutgoingAttachment {
                    filename: file.filename,
                    content_type: file.content_type,
                    data: data.0,
                },
            })
        }
        RemoteAttachmentJob::Open(file) => {
            let suffix = file
                .filename
                .rsplit_once('.')
                .map(|(_, ext)| ext)
                .filter(|ext| {
                    !ext.is_empty()
                        && ext.len() <= 12
                        && ext.bytes().all(|c| c.is_ascii_alphanumeric())
                })
                .unwrap_or("bin");
            let mut temp = tempfile::Builder::new()
                .prefix("jerc-attachment-")
                .suffix(&format!(".{suffix}"))
                .tempfile()?;
            {
                let mut output = std::io::BufWriter::with_capacity(64 * 1024, &mut temp);
                backend.download_native_attachment_into(mailbox, &file, &mut output)?;
                output.flush()?;
            }
            Ok(RemoteAttachmentResult::Open(Arc::new(
                temp.into_temp_path(),
            )))
        }
        RemoteAttachmentJob::Save { directory, files } => {
            let mut count = 0;
            let mut first_error = None;
            for (index, file) in files {
                let result = (|| -> anyhow::Result<()> {
                    let mut temp = tempfile::NamedTempFile::new_in(&directory)?;
                    {
                        let mut output = std::io::BufWriter::with_capacity(64 * 1024, &mut temp);
                        backend.download_native_attachment_into(mailbox, &file, &mut output)?;
                        output.flush()?;
                    }
                    // Download into a private file and publish only complete bytes.
                    // persist_noclobber never replaces an existing file/symlink.
                    let name = crate::app::attachment_safe_name(&file.filename, index);
                    let (stem, ext) = name
                        .rsplit_once('.')
                        .filter(|(s, e)| !s.is_empty() && !e.is_empty())
                        .unwrap_or((&name, ""));
                    for attempt in 0..10_000 {
                        let candidate = if attempt == 0 {
                            name.clone()
                        } else if ext.is_empty() {
                            format!("{stem} ({attempt})")
                        } else {
                            format!("{stem} ({attempt}).{ext}")
                        };
                        match temp.persist_noclobber(directory.join(candidate)) {
                            Ok(_) => return Ok(()),
                            Err(error)
                                if error.error.kind() == std::io::ErrorKind::AlreadyExists =>
                            {
                                temp = error.file
                            }
                            Err(error) => return Err(error.error.into()),
                        }
                    }
                    anyhow::bail!("too many attachments with the same filename")
                })();
                match result {
                    Ok(()) => count += 1,
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(format!("{error:#}"));
                        }
                    }
                }
            }
            Ok(RemoteAttachmentResult::Saved {
                count,
                directory,
                error: first_error,
            })
        }
    }
}

/// One attachment fetch, shared by the foreground fallback and the
/// independent read-only worker. Reuse raw MIME across sessions; never block
/// the UI on reading, parsing, writing, or pruning the on-disk store.
pub(super) fn fetch_attachments(
    backend: &mut dyn MailBackend,
    mailbox: &str,
    id: &MessageId,
    cache: Option<&(PathBuf, CacheIdentity)>,
) -> anyhow::Result<Vec<OutgoingAttachment>> {
    if let Some((dir, validity)) = cache
        && let Some(raw) = (RawStore { dir: dir.clone() }).read(mailbox, validity, id)
        && let Ok(attachments) = reader_attachments(&raw)
    {
        crate::perf::record("attachment_raw_disk_hit", None, Duration::ZERO, true);
        return Ok(attachments);
    }
    crate::perf::record("attachment_raw_disk_miss", None, Duration::ZERO, true);
    let raw = backend.fetch_raw(mailbox, id)?;
    // Don't store corrupt raw MIME. A successful fetch and extraction can be
    // cached for future restarts, including when offline.
    let attachments = reader_attachments(&raw)?;
    if let Some((dir, validity)) = cache {
        let _ = (RawStore { dir: dir.clone() }).write(mailbox, validity, id, &raw);
    }
    Ok(attachments)
}

/// Read exactly the identity returned by the notification checkpoint. A
/// missing/deleted/oversized message produces a generic count, never the
/// unrelated first row of the mailbox. MIME Date is not an arrival clock.
pub(super) fn new_mail_preview(
    backend: &mut dyn MailBackend,
    mailbox: &str,
    count: usize,
    candidate: MessageId,
) -> WorkerEventKind {
    let mut id = None;
    let mut sender = String::new();
    let mut subject = String::new();
    let mut excerpt = String::new();
    if let Some(result) = backend.notification_preview(mailbox, &candidate) {
        if let Ok((from, title, body)) = result {
            id = Some(candidate.clone());
            sender = from;
            subject = title;
            excerpt = body;
        }
    } else if let Ok(raw) = backend.notification_raw(mailbox, &candidate)
        && raw.len() <= crate::mail::MAX_BODY_MESSAGE_BYTES
        && let Ok(message) = crate::mail::parse_summary(
            candidate.clone(),
            &raw,
            raw.len() as u64,
            crate::model::MessageFlags::empty(),
        )
    {
        id = Some(candidate.clone());
        sender = if message.from_name.is_empty() {
            message.from_address.clone()
        } else {
            message.from_name.clone()
        };
        subject = message.subject.clone();
        if let Ok(body) = crate::mail::parse_body_compact(candidate, &raw) {
            excerpt = body.display_text(false).chars().take(400).collect();
        }
    }
    WorkerEventKind::NewMailPreview {
        count,
        id,
        sender,
        subject,
        excerpt,
    }
}

pub(super) fn write_export_stream(
    path: &std::path::Path,
    stream: impl FnOnce(&mut dyn Write) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Private from creation, atomic on success, and automatically removed
    // after a partial network failure.
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing export parent"))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    stream(tmp.as_file_mut())?;
    if tmp.as_file().metadata()?.len() == 0 {
        anyhow::bail!("export returned an empty RFC 5322 message");
    }
    tmp.flush()?;
    tmp.persist(path)?;
    Ok(())
}

/// Local peer updates run outside the input/render loop. WKD is opt-in per
/// lookup and never runs as part of a normal mailbox refresh.
pub(super) fn crypto_action(kind: &ActionKind) -> Option<WorkerEventKind> {
    use crate::openpgp::autocrypt::{extensions, observe};
    let result = match kind {
        ActionKind::LearnAutocrypt { identity, headers } => {
            for raw in headers.iter().take(32) {
                if let Err(error) = observe(identity, raw.as_bytes()) {
                    return Some(WorkerEventKind::AutocryptResult(Err(format!(
                        "Autocrypt key learning failed: {error:#}"
                    ))));
                }
            }
            return None;
        }
        ActionKind::AutocryptVerify {
            identity,
            contact,
            fingerprint,
        } => extensions::verify_peer(identity, contact, fingerprint)
            .map(|()| format!("Verified OpenPGP fingerprint for {contact}")),
        ActionKind::AutocryptWkd { identity, contacts } => (|| {
            let mut found = 0;
            for contact in contacts.iter().take(8) {
                if extensions::discover_wkd(identity, contact)? {
                    found += 1;
                }
            }
            Ok(format!("WKD: {found} new key(s) found"))
        })(),
        _ => unreachable!(),
    };
    Some(WorkerEventKind::AutocryptResult(
        result.map_err(|e| format!("{e:#}")),
    ))
}

#[cfg(test)]
mod preview_writer_tests {
    use super::PreviewWriter;
    use std::io::Write;

    #[test]
    fn preview_limit_checks_actual_bytes_not_a_remote_size_hint() {
        let limit = 24 * 1024 * 1024;
        let mut writer = PreviewWriter(vec![0; limit - 1]);
        assert!(writer.write_all(&[1, 2]).is_err());
        assert_eq!(writer.0.len(), limit - 1);
        writer.write_all(&[1]).unwrap();
        assert_eq!(writer.0.len(), limit);
        assert!(writer.write_all(&[2]).is_err());
    }
}
