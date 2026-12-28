use crate::outgoing::{prepare_wire, prepare_graph_wire};
use super::build_draft;
use crate::model::{OutgoingAttachment, OutgoingMessage};

fn message() -> OutgoingMessage {
    OutgoingMessage {
        from: "sender@example.org".to_owned(),
        to: String::new(),
        cc: String::new(),
        bcc: String::new(),
        subject: "Unsent 🎉".to_owned(),
        body: "The unsent body".to_owned(),
        html_body: None,
        attachments: Vec::new(),
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        openpgp: None,
    }
}

#[test]
fn missing_sender_has_an_actionable_error() {
    let mut message = message();
    message.from.clear();
    let error = build_draft(&message, "").unwrap_err();
    assert!(error.to_string().contains("config.toml"));
}

#[test]
fn draft_with_no_recipients_does_not_leak_placeholder_to() {
    let raw = build_draft(&message(), "sender@example.org").unwrap();
    let headers = String::from_utf8_lossy(&raw);
    let headers = headers.split("\r\n\r\n").next().unwrap();
    assert!(headers.contains("X-Unsent: 1"));
    assert!(!headers.lines().any(|line| line.starts_with("To:")));
    assert!(headers.contains("Subject: "));
}

#[test]
fn draft_keeps_partially_typed_to_and_private_bcc() {
    let mut draft = message();
    draft.to = "someone@gmail".to_owned();
    draft.cc = "other@example.org".to_owned();
    draft.bcc = "hidden@example.org".to_owned();
    let raw = build_draft(&draft, "sender@example.org").unwrap();
    let headers = String::from_utf8_lossy(&raw);
    let headers = headers.split("\r\n\r\n").next().unwrap();
    assert!(headers.contains("To: someone@gmail\r\n"));
    assert!(headers.contains("Cc: other@example.org\r\n"));
    assert!(headers.contains("Bcc: hidden@example.org\r\n"));
    assert!(!headers.contains("To: sender@example.org"));
}

#[test]
fn draft_preserves_actual_mime_attachments() {
    let mut draft = message();
    draft.attachments.push(OutgoingAttachment {
        filename: "notes.txt".to_owned(),
        content_type: "text/plain".to_owned(),
        data: b"hello from attachment".to_vec(),
    });
    let raw = build_draft(&draft, "sender@example.org").unwrap();
    let attachments = crate::mail::extract_attachments(&raw).unwrap();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].filename, "notes.txt");
    assert_eq!(attachments[0].data, b"hello from attachment");
}

#[test]
fn rejects_header_injection_in_unfinished_drafts() {
    let mut draft = message();
    draft.to = "someone@example.org\r\nBcc: attacker@example.org".to_owned();
    assert!(build_draft(&draft, "sender@example.org").is_err());
}

#[test]
fn graph_submission_keeps_bcc_without_changing_smtp_wire() {
    let mut mail = message();
    mail.to = "visible@example.org".into();
    mail.bcc = "Hidden <hidden@example.org>".into();
    let (_, smtp) = prepare_wire(&mail, "me@example.org").unwrap();
    let graph = prepare_graph_wire(&mail, "me@example.org").unwrap();
    let smtp = String::from_utf8(smtp).unwrap();
    let graph = String::from_utf8(graph).unwrap();
    assert!(!smtp.contains("Bcc:"));
    assert!(graph.starts_with("Bcc: hidden@example.org\r\n"));
}
