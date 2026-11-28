//! Large-message retrieval using bounded, UID-scoped MIME section requests.
//! Small messages keep the existing raw MIME parser and streaming FETCH path.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use io_imap::types::fetch::{Part, Section};

const MAX_PARTS: usize = 128;
const MAX_DEPTH: usize = 12;
const MAX_TEXT_PART: usize = 2 * 1024 * 1024;
const MAX_MIME_HEADER: usize = 64 * 1024;
const TRANSFER_CHUNK: usize = 256 * 1024;
const MAX_EXPORT_BYTES: usize = 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
struct MimePart {
    path: Vec<NonZeroU32>,
    kind: String,
    name: String,
    encoding: String,
    size: usize, // IMAP BODYSTRUCTURE reports transfer-encoded octets.
}

#[derive(Default)]
struct BodyPlan {
    plain: Option<MimePart>,
    html: Option<MimePart>,
    attachments: Vec<MimePart>,
    parts: usize,
}

fn plan(structure: &BodyStructure<'_>) -> Option<BodyPlan> {
    let mut result = BodyPlan::default();
    collect(structure, &mut Vec::new(), false, &mut result)?;
    Some(result)
}

fn collect(
    structure: &BodyStructure<'_>,
    path: &mut Vec<NonZeroU32>,
    related_resource: bool,
    plan: &mut BodyPlan,
) -> Option<()> {
    plan.parts += 1;
    if path.len() > MAX_DEPTH || plan.parts > MAX_PARTS {
        return None;
    }
    match structure {
        BodyStructure::Multi {
            bodies,
            subtype,
            extension_data,
        } => {
            let subtype: &[u8] = subtype.as_ref();
            let related = subtype.eq_ignore_ascii_case(b"related");
            // Preserve special MIME semantics rather than treating signed,
            // encrypted, nested attached messages, or explicit related roots
            // as ordinary text. The raw parser remains the fallback.
            if related_resource
                || !(related
                    || subtype.eq_ignore_ascii_case(b"mixed")
                    || subtype.eq_ignore_ascii_case(b"alternative"))
                || extension_data.as_ref().is_some_and(|data| {
                    data.tail
                        .as_ref()
                        .and_then(|tail| tail.disposition.as_ref())
                        .is_some_and(|(kind, _)| {
                            let kind: &[u8] = kind.as_ref();
                            kind.eq_ignore_ascii_case(b"attachment")
                        })
                        || (related
                            && data.parameter_list.iter().any(|(key, _)| {
                                let key: &[u8] = key.as_ref();
                                key.eq_ignore_ascii_case(b"start")
                            }))
                })
            {
                return None;
            }
            for (index, child) in bodies.as_ref().iter().enumerate() {
                path.push(NonZeroU32::new(u32::try_from(index + 1).ok()?)?);
                collect(child, path, related && index != 0, plan)?;
                path.pop();
            }
        }
        BodyStructure::Single {
            body,
            extension_data,
        } => {
            let disposition = extension_data
                .as_ref()
                .and_then(|data| data.tail.as_ref())
                .and_then(|tail| tail.disposition.as_ref());
            let explicit_attachment = disposition.is_some_and(|(kind, _)| {
                let kind: &[u8] = kind.as_ref();
                kind.eq_ignore_ascii_case(b"attachment")
            });
            let filename = disposition
                .into_iter()
                .flat_map(|(_, pairs)| pairs.iter())
                .chain(body.basic.parameter_list.iter())
                .find(|(key, _)| {
                    let key: &[u8] = key.as_ref();
                    key.eq_ignore_ascii_case(b"filename") || key.eq_ignore_ascii_case(b"name")
                })
                .map(|(_, value)| {
                    let value: &[u8] = value.as_ref();
                    String::from_utf8_lossy(value).into_owned()
                });
            let kind = match &body.specific {
                SpecificFields::Text { subtype, .. } => {
                    let subtype: &[u8] = subtype.as_ref();
                    format!(
                        "text/{}",
                        String::from_utf8_lossy(subtype).to_ascii_lowercase()
                    )
                }
                SpecificFields::Basic { r#type, subtype } => {
                    let major: &[u8] = r#type.as_ref();
                    let minor: &[u8] = subtype.as_ref();
                    format!(
                        "{}/{}",
                        String::from_utf8_lossy(major).to_ascii_lowercase(),
                        String::from_utf8_lossy(minor).to_ascii_lowercase()
                    )
                }
                _ => return None,
            };
            if matches!(
                kind.as_str(),
                "text/calendar"
                    | "text/vnd.google.email-reaction+json"
                    | "application/pkcs7-mime"
                    | "application/x-pkcs7-mime"
                    | "application/pgp-encrypted"
            ) || kind.starts_with("message/")
            {
                return None;
            }
            let encoding: &[u8] = body.basic.content_transfer_encoding.as_ref();
            let name = filename
                .as_deref()
                .unwrap_or("")
                .rsplit(['/', '\\'])
                .next()?
                .trim();
            let part = MimePart {
                path: if path.is_empty() {
                    vec![NonZeroU32::MIN]
                } else {
                    path.clone()
                },
                kind,
                name: if name.is_empty() || name == "." || name == ".." {
                    format!("attachment-{}", plan.attachments.len() + 1)
                } else {
                    name.to_owned()
                },
                encoding: String::from_utf8_lossy(encoding).to_ascii_lowercase(),
                size: body.basic.size as usize,
            };
            if !explicit_attachment
                && filename.is_none()
                && !related_resource
                && matches!(part.kind.as_str(), "text/plain" | "text/html")
            {
                let slot = if part.kind == "text/plain" {
                    &mut plan.plain
                } else {
                    &mut plan.html
                };
                // Do not silently omit composite text bodies.
                if slot.is_some() {
                    return None;
                }
                *slot = Some(part);
            } else {
                plan.attachments.push(part);
            }
        }
    }
    Some(())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AttachmentKey {
    mailbox: String,
    id: MessageId,
    path: Vec<NonZeroU32>,
}

impl ImapBackend {
    // Do not accept unrelated unsolicited FETCH responses as the requested UID.
    fn fetch_uid_items(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        mut items: Vec<MessageDataItemName<'static>>,
    ) -> Result<Vec<MessageDataItem<'static>>> {
        self.ensure_selected(mailbox)?;
        self.check_uid_generation(id)?;
        let uid = Self::uid_from_id(id)?;
        items.push(MessageDataItemName::Uid);
        let sequence = Self::uid_sequence(id)?;
        let fetched = complete_imap_output(
            self.session()?.fetch(
                sequence,
                items.into(),
                ImapMessageFetchOptions {
                    uid: true,
                    ..Default::default()
                },
            )?,
            "MIME section FETCH",
        )?;
        let mut matches = fetched.into_values().filter(|items| {
            items
                .as_ref()
                .iter()
                .any(|item| matches!(item, MessageDataItem::Uid(value) if value.get() == uid))
        });
        let items = matches
            .next()
            .context("IMAP server did not return requested UID")?;
        anyhow::ensure!(matches.next().is_none(), "duplicate IMAP MIME response UID");
        Ok(items.as_ref().to_vec())
    }

    fn body_info(
        &mut self,
        mailbox: &str,
        id: &MessageId,
    ) -> Result<(usize, BodyStructure<'static>)> {
        let items = self.fetch_uid_items(
            mailbox,
            id,
            vec![
                MessageDataItemName::Rfc822Size,
                MessageDataItemName::BodyStructure,
            ],
        )?;
        let (mut size, mut structure) = (None, None);
        for item in items {
            match item {
                MessageDataItem::Rfc822Size(value) => size = Some(value as usize),
                MessageDataItem::BodyStructure(value) => structure = Some(value),
                _ => {}
            }
        }
        Ok((
            size.context("missing IMAP message size")?,
            structure.context("missing IMAP MIME structure")?,
        ))
    }

    fn section_chunk(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        section: Section<'static>,
        offset: u32,
        count: usize,
    ) -> Result<Vec<u8>> {
        let count32 =
            NonZeroU32::new(u32::try_from(count)?).context("empty IMAP section request")?;
        let items = self.fetch_uid_items(
            mailbox,
            id,
            vec![MessageDataItemName::BodyExt {
                section: Some(section.clone()),
                partial: Some((offset, count32)),
                peek: true,
            }],
        )?;
        let mut data = None;
        for item in items {
            if let MessageDataItem::BodyExt {
                section: Some(returned),
                origin: Some(origin),
                data: value,
            } = item
                && returned == section
                && origin == offset
            {
                anyhow::ensure!(data.is_none(), "duplicate IMAP body section");
                data = value.into_option().map(Cow::into_owned);
            }
        }
        let data = data.context("IMAP server did not return requested partial body section")?;
        anyhow::ensure!(
            data.len() <= count,
            "IMAP server exceeded requested section size"
        );
        Ok(data)
    }

    fn section_part(part: &MimePart) -> Result<Part> {
        Ok(Part(
            part.path
                .clone()
                .try_into()
                .map_err(|_| anyhow!("empty IMAP MIME part path"))?,
        ))
    }

    fn read_text_part(&mut self, mailbox: &str, id: &MessageId, part: &MimePart) -> Result<String> {
        anyhow::ensure!(
            part.size <= MAX_TEXT_PART,
            "IMAP text part exceeds reader limit"
        );
        if part.size == 0 {
            return Ok(String::new());
        }
        let path = Self::section_part(part)?;
        let mut raw = self.section_chunk(
            mailbox,
            id,
            Section::Mime(path.clone()),
            0,
            MAX_MIME_HEADER + 1,
        )?;
        anyhow::ensure!(
            raw.len() <= MAX_MIME_HEADER && (raw.ends_with(b"\r\n\r\n") || raw.ends_with(b"\n\n")),
            "incomplete or oversized IMAP MIME header"
        );
        let content = self.section_chunk(mailbox, id, Section::Part(path), 0, part.size + 1)?;
        anyhow::ensure!(
            content.len() == part.size,
            "IMAP text section size mismatch"
        );
        raw.extend_from_slice(&content);
        // Decode transfer encoding and charset using the same parser as small mail.
        let decoded = parse_body_compact(id.clone(), &raw)?;
        let text = if part.kind == "text/html" {
            decoded.html_source
        } else {
            decoded.plain_text
        };
        Ok(text
            .context("IMAP section is not the expected text MIME part")?
            .to_string())
    }

    pub(super) fn reader_body(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        size_hint: Option<u64>,
    ) -> Result<MessageBody> {
        if Self::decode_uid(id)?.0.is_some()
            && size_hint.is_some_and(|size| size > 0 && size <= MAX_BODY_MESSAGE_BYTES as u64)
        {
            let raw = self.fetch_raw_limited(mailbox, id, MAX_BODY_MESSAGE_BYTES)?;
            return parse_body_compact(id.clone(), &raw).context("parsing IMAP message body");
        }
        let (size, structure) = self.body_info(mailbox, id)?;
        if size <= MAX_BODY_MESSAGE_BYTES {
            let raw = self.fetch_raw_limited(mailbox, id, MAX_BODY_MESSAGE_BYTES)?;
            return parse_body_compact(id.clone(), &raw).context("parsing IMAP message body");
        }
        let plan = plan(&structure).context(
            "large IMAP message has an unsupported MIME structure; export the raw message instead",
        )?;
        let plain = plan
            .plain
            .as_ref()
            .map(|part| self.read_text_part(mailbox, id, part))
            .transpose()?;
        let html = plan
            .html
            .as_ref()
            .map(|part| self.read_text_part(mailbox, id, part))
            .transpose()?;
        crate::mail::compact_message_body(
            id.clone(),
            plain,
            html,
            plan.attachments.into_iter().map(|part| part.name).collect(),
        )
    }

    pub(super) fn reader_notification(&mut self, mailbox: &str, id: &MessageId) -> Result<Vec<u8>> {
        // Do not poison a shared background connection by aborting an oversized
        // raw FETCH during new-mail notifications. Headers still identify mail.
        let (size, _) = self.body_info(mailbox, id)?;
        if size <= MAX_BODY_MESSAGE_BYTES {
            return self.fetch_raw_limited(mailbox, id, MAX_BODY_MESSAGE_BYTES);
        }
        let raw = self.section_chunk(mailbox, id, Section::Header(None), 0, MAX_MIME_HEADER + 1)?;
        anyhow::ensure!(
            raw.len() <= MAX_MIME_HEADER,
            "IMAP notification header exceeds limit"
        );
        Ok(raw)
    }

    pub(super) fn large_attachments(
        &mut self,
        mailbox: &str,
        id: &MessageId,
    ) -> Result<Option<Vec<crate::backend::RemoteAttachment>>> {
        let (size, structure) = self.body_info(mailbox, id)?;
        if size <= MAX_BODY_MESSAGE_BYTES {
            return Ok(None);
        }
        let Some(plan) = plan(&structure) else {
            return Ok(None);
        };
        // Unsupported encodings use the existing exact MIME parser fallback.
        if plan
            .attachments
            .iter()
            .any(|part| !supported_encoding(&part.encoding))
        {
            return Ok(None);
        }
        let generation = self
            .selected_uid_validity
            .context("IMAP mailbox lacks UIDVALIDITY")?;
        let entries = plan
            .attachments
            .into_iter()
            .map(|part| {
                Ok(crate::backend::RemoteAttachment {
                    identity: crate::model::CacheIdentity::Imap(generation),
                    blob_id: serde_json::to_string(&AttachmentKey {
                        mailbox: mailbox.to_owned(),
                        id: id.clone(),
                        path: part.path,
                    })?,
                    filename: part.name,
                    content_type: part.kind,
                    // Encoded size is a conservative preview/transfer bound, not
                    // an exact decoded size (base64 whitespace/padding is unknown).
                    size: part.size,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(entries))
    }

    pub(super) fn stream_large_attachment(
        &mut self,
        mailbox: &str,
        attachment: &crate::backend::RemoteAttachment,
        writer: &mut dyn Write,
    ) -> Result<()> {
        let key: AttachmentKey = serde_json::from_str(&attachment.blob_id)
            .context("invalid IMAP attachment identity")?;
        anyhow::ensure!(
            key.mailbox == mailbox,
            "IMAP attachment belongs to a different mailbox"
        );
        self.ensure_selected(mailbox)?;
        self.check_uid_generation(&key.id)?;
        anyhow::ensure!(
            attachment.identity.uid_validity().is_some()
                && attachment.identity.uid_validity() == self.selected_uid_validity,
            "IMAP attachment belongs to a stale mailbox generation"
        );
        let (_, structure) = self.body_info(mailbox, &key.id)?;
        let plan = plan(&structure).context("unsupported IMAP attachment MIME structure")?;
        let part = plan
            .attachments
            .into_iter()
            .find(|part| part.path == key.path)
            .context("IMAP attachment no longer exists")?;
        anyhow::ensure!(
            part.name == attachment.filename
                && part.kind == attachment.content_type
                && part.size == attachment.size
                && part.size <= MAX_EXPORT_BYTES
                && supported_encoding(&part.encoding),
            "IMAP attachment size or encoding is invalid or exceeds export limit"
        );
        let section = Section::Part(Self::section_part(&part)?);
        let mut decoder = Base64Chunks::default();
        let mut offset = 0usize;
        while offset < part.size {
            let count = TRANSFER_CHUNK.min(part.size - offset);
            let requested = count + if offset + count == part.size { 1 } else { 0 };
            let bytes = self.section_chunk(
                mailbox,
                &key.id,
                section.clone(),
                u32::try_from(offset)?,
                requested,
            )?;
            anyhow::ensure!(bytes.len() == count, "incomplete IMAP attachment section");
            if part.encoding == "base64" {
                decoder.write(&bytes, writer)?;
            } else {
                writer.write_all(&bytes)?;
            }
            offset += count;
        }
        if part.encoding == "base64" {
            decoder.finish()?;
        }
        Ok(())
    }
}

fn supported_encoding(encoding: &str) -> bool {
    matches!(encoding, "base64" | "7bit" | "8bit" | "binary")
}

/// MIME base64 line wrapping and arbitrary IMAP chunk boundaries are unrelated.
/// Keep at most three encoded characters between chunks and reject data after padding.
#[derive(Default)]
struct Base64Chunks {
    pending: Vec<u8>,
    decoded: Vec<u8>,
    ended: bool,
}

impl Base64Chunks {
    fn write(&mut self, bytes: &[u8], writer: &mut dyn Write) -> Result<()> {
        self.pending
            .extend(bytes.iter().copied().filter(|b| !b.is_ascii_whitespace()));
        anyhow::ensure!(
            !self.ended || self.pending.is_empty(),
            "data after MIME base64 padding"
        );
        let count = self.pending.len() / 4 * 4;
        if count > 0 {
            self.decoded.clear();
            STANDARD
                .decode_vec(&self.pending[..count], &mut self.decoded)
                .context("invalid MIME base64 attachment")?;
            self.ended = self.pending[..count].contains(&b'=');
            writer.write_all(&self.decoded)?;
            self.pending.drain(..count);
            anyhow::ensure!(
                !self.ended || self.pending.is_empty(),
                "data after MIME base64 padding"
            );
        }
        Ok(())
    }
    fn finish(self) -> Result<()> {
        anyhow::ensure!(self.pending.is_empty(), "incomplete MIME base64 attachment");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn text(subtype: &'static str, size: u32) -> BodyStructure<'static> {
        use io_imap::types::{
            body::{BasicFields, Body},
            core::NString,
        };
        BodyStructure::Single {
            body: Body {
                basic: BasicFields {
                    parameter_list: vec![],
                    id: NString(None),
                    description: NString(None),
                    content_transfer_encoding: "7bit".try_into().unwrap(),
                    size,
                },
                specific: SpecificFields::Text {
                    subtype: subtype.try_into().unwrap(),
                    number_of_lines: 1,
                },
            },
            extension_data: None,
        }
    }

    fn image() -> BodyStructure<'static> {
        use io_imap::types::{
            body::{BasicFields, Body},
            core::NString,
        };
        BodyStructure::Single {
            body: Body {
                basic: BasicFields {
                    parameter_list: vec![(
                        "name".try_into().unwrap(),
                        "large.png".try_into().unwrap(),
                    )],
                    id: NString(Some("<image-id>".try_into().unwrap())),
                    description: NString(None),
                    content_transfer_encoding: "base64".try_into().unwrap(),
                    size: 23_000_000,
                },
                specific: SpecificFields::Basic {
                    r#type: "image".try_into().unwrap(),
                    subtype: "png".try_into().unwrap(),
                },
            },
            extension_data: None,
        }
    }

    fn multipart(
        subtype: &'static str,
        children: Vec<BodyStructure<'static>>,
    ) -> BodyStructure<'static> {
        BodyStructure::Multi {
            bodies: children.try_into().unwrap(),
            subtype: subtype.try_into().unwrap(),
            extension_data: None,
        }
    }

    #[test]
    fn large_related_image_selects_only_readable_sections() {
        let structure = multipart(
            "related",
            vec![
                multipart("alternative", vec![text("plain", 32), text("html", 112)]),
                image(),
            ],
        );
        let plan = plan(&structure).unwrap();
        let numbers = |part: &MimePart| part.path.iter().map(|n| n.get()).collect::<Vec<_>>();
        assert_eq!(numbers(plan.plain.as_ref().unwrap()), vec![1, 1]);
        assert_eq!(numbers(plan.html.as_ref().unwrap()), vec![1, 2]);
        assert_eq!(plan.attachments.len(), 1);
        assert_eq!(numbers(&plan.attachments[0]), vec![2]);
        assert_eq!(plan.attachments[0].name, "large.png");
        assert_eq!(plan.attachments[0].size, 23_000_000);
    }

    #[test]
    fn unsupported_or_composite_mime_is_not_silently_flattened() {
        assert!(plan(&multipart("signed", vec![text("plain", 12), image()])).is_none());
        assert!(
            plan(&multipart(
                "mixed",
                vec![text("plain", 12), text("plain", 15)]
            ))
            .is_none()
        );
    }

    #[test]
    fn base64_stream_handles_chunk_boundaries_and_wrapping() {
        let mut decoder = Base64Chunks::default();
        let mut output = Vec::new();
        for chunk in [b"aG".as_slice(), b"Vs\r\n", b"bG8", b"hIQ", b"==\r\n"] {
            decoder.write(chunk, &mut output).unwrap();
        }
        decoder.finish().unwrap();
        assert_eq!(output, b"hello!!");
    }
    #[test]
    fn base64_stream_rejects_truncated_or_trailing_data() {
        let mut decoder = Base64Chunks::default();
        decoder.write(b"aG", &mut Vec::new()).unwrap();
        assert!(decoder.finish().is_err());
        let mut decoder = Base64Chunks::default();
        decoder.write(b"YQ==", &mut Vec::new()).unwrap();
        assert!(decoder.write(b"Yg==", &mut Vec::new()).is_err());
    }
}
