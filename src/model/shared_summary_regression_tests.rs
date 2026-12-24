use std::sync::Arc;

use super::{MessageFlags, MessageId, MessageSummary};

fn summary() -> MessageSummary {
    let raw = b"From: Example <example@example.org>\r\nTo: Recipient <recipient@example.net>\r\nSubject: A very long immutable subject\r\nMessage-ID: <test@example.org>\r\nDate: Wed, 18 Nov 2026 10:00:00 +0000\r\n\r\nBody";
    crate::mail::parse_summary(
        MessageId("imap-uid:42:7".into()),
        raw,
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap()
}

#[test]
fn cloned_rows_share_headers_but_not_flags() {
    let first = summary();
    let mut second = first.clone();
    assert!(Arc::ptr_eq(&first.headers, &second.headers));
    second.flags.set(MessageFlags::SEEN, true);
    assert!(Arc::ptr_eq(&first.headers, &second.headers));
    assert!(first.unread());
    assert!(!second.unread());
}

#[test]
fn changing_metadata_uses_copy_on_write() {
    let first = summary();
    let mut second = first.clone();
    second.subject = "updated subject".into();
    assert!(!Arc::ptr_eq(&first.headers, &second.headers));
    assert_eq!(first.subject, "A very long immutable subject");
    assert_eq!(second.subject, "updated subject");
}

#[test]
fn legacy_flat_json_roundtrips_without_new_nested_headers_key() {
    let message = summary();
    let json = serde_json::to_value(&message).unwrap();
    assert!(json.get("headers").is_none());
    assert_eq!(json["subject"], "A very long immutable subject");
    assert!(json.get("flags").is_some());
    let restored: MessageSummary = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(restored.id, message.id);
    assert_eq!(restored.message_id, message.message_id);
    assert_eq!(restored.references, message.references);
    assert_eq!(restored.date_label, message.date_label);
    assert_eq!(serde_json::to_value(restored).unwrap(), json);
}

#[test]
fn compact_metadata_has_no_spare_vector_capacity() {
    let message = summary();
    assert_eq!(message.references.len(), 0);
    assert!(message.attachment_names_hint.is_empty());
    assert!(std::mem::size_of_val(&message.references) < std::mem::size_of::<Vec<String>>());
    assert!(std::mem::size_of_val(&message.date_label) < std::mem::size_of::<String>());
}
