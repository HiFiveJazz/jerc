//! Selective body retrieval uses the same renderer as MIME-based backends.
//! Related inline images remain independent attachment blobs.
//! Unsupported MIME trees still fall back to the original message.
use super::*;
use crate::backend::RemoteAttachment;

const MAX_PART_BYTES: usize = 2 * 1024 * 1024;
const MAX_PARTS: usize = 128;

#[derive(Debug, PartialEq, Eq)]
struct AttachmentRef {
    blob: String,
    name: String,
    size: usize,
    content_type: String,
}

// Be conservative: preserve MIME parser semantics for signed/encrypted mail,
// embedded messages and calendar/reaction quirks. Related image blobs
// need not be fetched with the readable text.
fn simple_tree(part: &Value, depth: usize) -> bool {
    let mut remaining = MAX_PARTS;
    bounded_tree(part, depth, &mut remaining)
}

fn bounded_tree(part: &Value, depth: usize, remaining: &mut usize) -> bool {
    if depth > 12 || *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    let Some(kind) = part["type"].as_str() else {
        return false;
    };
    if matches!(
        kind,
        "multipart/mixed" | "multipart/alternative" | "multipart/related"
    ) {
        return part["subParts"].as_array().is_some_and(|parts| {
            !parts.is_empty()
                && parts.len() <= MAX_PARTS
                && parts.iter().all(|p| bounded_tree(p, depth + 1, remaining))
        });
    }
    !kind.starts_with("multipart/")
        && !kind.starts_with("message/")
        && !matches!(
            kind,
            "application/pkcs7-mime"
                | "application/x-pkcs7-mime"
                | "application/pgp-encrypted"
                | "text/calendar"
                | "text/vnd.google.email-reaction+json"
        )
        && (inline_image(part)
            || (part["cid"].is_null()
                && part["location"].is_null()
                && part["disposition"].as_str() != Some("inline")))
}

fn inline_image(part: &Value) -> bool {
    part["type"]
        .as_str()
        .is_some_and(|kind| kind.starts_with("image/"))
        && (part["cid"].is_string()
            || part["location"].is_string()
            || part["disposition"].as_str() == Some("inline"))
}

fn collect_inline_images<'a>(part: &'a Value, parts: &mut Vec<&'a Value>) {
    if inline_image(part) {
        // The server may omit inline body images from the attachment list.
        // Deduplicate by MIME part identity, not by name.
        let duplicate = parts.iter().any(|other| {
            if let Some(id) = part["partId"].as_str() {
                other["partId"].as_str() == Some(id)
            } else {
                part["blobId"].is_string() && other["blobId"] == part["blobId"]
            }
        });
        if !duplicate {
            parts.push(part);
        }
    }
    if let Some(children) = part["subParts"].as_array() {
        for child in children {
            collect_inline_images(child, parts);
        }
    }
}

fn attachment_refs(email: &Value) -> Option<Vec<AttachmentRef>> {
    if !simple_tree(&email["bodyStructure"], 0) {
        return None;
    }
    let mut parts: Vec<&Value> = email["attachments"].as_array()?.iter().collect();
    collect_inline_images(&email["bodyStructure"], &mut parts);
    if parts.len() > MAX_PARTS {
        return None;
    }
    let mut refs = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if !simple_tree(part, 0) {
            return None;
        }
        let blob = part["blobId"].as_str()?.to_owned();
        if blob.is_empty() {
            return None;
        }
        let name = part["name"]
            .as_str()
            .unwrap_or("")
            .rsplit(['/', '\\'])
            .next()?
            .trim();
        let name = if name.is_empty() || name == "." || name == ".." {
            format!("attachment-{}", index + 1)
        } else {
            name.to_owned()
        };
        refs.push(AttachmentRef {
            blob,
            name,
            size: usize::try_from(part["size"].as_u64()?).ok()?,
            content_type: part["type"].as_str()?.to_owned(),
        });
    }
    Some(refs)
}

fn body_part(email: &Value, key: &str, expected_type: &str) -> Option<Option<String>> {
    let parts = email[key].as_array()?;
    // The existing reader uses one plain and one HTML alternative. Fall back
    // for composite or media bodies, rather than silently dropping content.
    if parts.len() > MAX_PARTS {
        return None;
    }
    let mut readable = parts.iter().filter(|part| !inline_image(part));
    let Some(part) = readable.next() else {
        return Some(None);
    };
    if readable.next().is_some() {
        return None;
    }
    let kind = part["type"].as_str()?;
    if !matches!(kind, "text/plain" | "text/html") {
        return None;
    }
    let id = part["partId"].as_str()?;
    let value = email["bodyValues"].get(id)?;
    if value["isTruncated"].as_bool()? || value["isEncodingProblem"].as_bool()? {
        return None;
    }
    let text = value["value"].as_str()?;
    if text.len() > MAX_PART_BYTES {
        return None;
    }
    Some((kind == expected_type).then(|| text.to_owned()))
}

fn selective_body(id: MessageId, email: &Value) -> Result<Option<MessageBody>> {
    if matches!(
        email["bodyStructure"]["type"].as_str(),
        Some("multipart/signed" | "multipart/encrypted")
    ) {
        return Ok(None); // Signatures require exact original MIME bytes.
    }

    let Some(refs) = attachment_refs(email) else {
        return Ok(None);
    };
    let Some(plain) = body_part(email, "textBody", "text/plain") else {
        return Ok(None);
    };
    let Some(html) = body_part(email, "htmlBody", "text/html") else {
        return Ok(None);
    };
    if plain.is_none() && html.is_none() {
        return Ok(None);
    }
    crate::mail::compact_message_body(id, plain, html, refs.into_iter().map(|a| a.name).collect())
        .map(Some)
}

impl JmapBackend {
    fn body_data(&mut self, id: &MessageId, values: bool) -> Result<Option<Value>> {
        let result = self.call_with_blobs("Email/get", json!({
            "ids": [&id.0], "properties": ["id", "blobId", "bodyStructure", "textBody", "htmlBody", "bodyValues", "attachments"],
            "bodyProperties": ["partId", "blobId", "size", "name", "type", "disposition", "cid", "location", "subParts"],
            "fetchTextBodyValues": values, "fetchHTMLBodyValues": values, "maxBodyValueBytes": MAX_PART_BYTES,
        }));
        // Compatibility fallback only for method/argument rejection, not for
        // transport errors (which must reach the connection recovery path).
        let response = match result {
            Ok(response) => response,
            Err(error)
                if matches!(
                    error.downcast_ref::<MethodErrorType>(),
                    Some(
                        MethodErrorType::UnknownMethod
                            | MethodErrorType::InvalidArguments
                            | MethodErrorType::RequestTooLarge
                    )
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let response: GetResponse<Value> = decode_response(response, "Email/get")?;
        ensure!(
            response.list.len() == 1 && response.not_found.is_empty(),
            "JMAP message no longer exists; refresh the folder"
        );
        let email = response
            .list
            .into_iter()
            .next()
            .expect("one message checked");
        ensure!(
            email["id"].as_str() == Some(id.0.as_str()),
            "JMAP body response returned an unexpected ID"
        );
        Ok(Some(email))
    }

    pub(super) fn native_body(&mut self, id: &MessageId) -> Result<Option<MessageBody>> {
        match self.body_data(id, true)? {
            Some(email) => selective_body(id.clone(), &email),
            None => Ok(None),
        }
    }

    pub(super) fn native_attachments(
        &mut self,
        id: &MessageId,
        mailbox_id: String,
    ) -> Result<Option<Vec<RemoteAttachment>>> {
        if let Some(mut cached) = self
            .shared
            .lock()
            .ok()
            .and_then(|shared| shared.attachments.get(&id.0).cloned())
        {
            let account_id = self.session()?.account_id.clone();
            for entry in &mut cached {
                entry.identity = CacheIdentity::Jmap {
                    account_id: account_id.clone(),
                    mailbox_id: mailbox_id.clone(),
                    email_state: None,
                    query_state: None,
                };
            }
            return Ok(Some(cached));
        }
        let Some(email) = self.body_data(id, false)? else {
            return Ok(None);
        };
        let Some(refs) = attachment_refs(&email) else {
            return Ok(None);
        };
        let identity = CacheIdentity::Jmap {
            account_id: self.session()?.account_id.clone(),
            mailbox_id,
            email_state: None,
            query_state: None,
        };
        let entries: Vec<_> = refs
            .into_iter()
            .map(|part| RemoteAttachment {
                identity: identity.clone(),
                blob_id: part.blob,
                filename: part.name,
                content_type: part.content_type,
                size: part.size,
            })
            .collect();
        if let Ok(mut shared) = self.shared.lock() {
            shared.remember_attachments(&id.0, entries.clone());
        }
        Ok(Some(entries))
    }
}

#[cfg(test)]
mod tests;
