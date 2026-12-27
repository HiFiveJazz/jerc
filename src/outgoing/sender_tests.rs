use super::{sender_from_account, sent_copy_targets};
use crate::config::AccountConfig;

fn account(from: Option<&str>, outgoing: &str, source: &str) -> AccountConfig {
    AccountConfig {
        name: "Test".into(),
        source: source.into(),
        email: None,
        imap_username: None,
        smtp_username: None,
        imap_host: None,
        smtp_host: None,
        send_delay_seconds: None,
                imap_port: None,
        smtp_port: None,
        default_mailbox: "INBOX".into(),
        exclude_mailboxes: Vec::new(),
        source_cred_cmd: None,
        openpgp: None,
        from: from.map(str::to_owned),
        signature: None,
        mailbox_signatures: Default::default(),
        outgoing: Some(outgoing.into()),
        outgoing_cred_cmd: None,
        copy_to: None,
        oauth: None,
        page_size: 100,
    }
}

#[test]
fn native_jmap_configuration_uses_incoming_identity_and_no_smtp_sender() {
    let config = account(
        None,
        "jmap",
        "jmaps://sender%40example.org@mail.example.org",
    );
    assert_eq!(sender_from_account(&config), "sender@example.org");
    assert!(super::from_account(&config).unwrap().is_none());
    let invalid = account(
        None,
        "jmap",
        "imaps://sender%40example.org@mail.example.org",
    );
    assert!(super::from_account(&invalid).is_err());
}

#[test]
fn explicit_sent_policy_supports_disabled_multiple_and_auto() {
    assert!(sent_copy_targets(None).is_none());
    assert!(sent_copy_targets(Some("auto")).is_none());
    assert_eq!(sent_copy_targets(Some("")), Some(Vec::new()));
    assert_eq!(sent_copy_targets(Some("none")), Some(Vec::new()));
    assert_eq!(
        sent_copy_targets(Some(" Sent, Archive, Sent ")),
        Some(vec!["Sent".into(), "Archive".into()])
    );
}

#[test]
fn missing_from_uses_decoded_smtp_login_for_drafts_and_send() {
    let config = account(
        None,
        "smtps://jazz%40gmail.com@smtp.gmail.com:465",
        "imaps://different%40gmail.com@imap.gmail.com:993",
    );
    let from = sender_from_account(&config);
    assert_eq!(from, "jazz@gmail.com");
    let draft = crate::model::OutgoingMessage {
        from,
        to: String::new(),
        cc: String::new(),
        bcc: String::new(),
        subject: "Test unsent".into(),
        body: "Body".into(),
        html_body: None,
        attachments: Vec::new(),
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        openpgp: None,
    };
    let wire = super::build_draft(&draft, "").unwrap();
    let headers = String::from_utf8_lossy(&wire);
    assert!(headers.contains("From: jazz@gmail.com"));
    assert!(headers.contains("X-Unsent: 1"));
}

#[test]
fn explicit_from_preserves_display_name() {
    let config = account(
        Some("Jazz Bhatia <jazz@gmail.com>"),
        "smtps://jazz%40gmail.com@smtp.gmail.com",
        "imaps://jazz%40gmail.com@imap.gmail.com",
    );
    assert_eq!(sender_from_account(&config), "Jazz Bhatia <jazz@gmail.com>");
}

#[test]
fn falls_back_to_imap_login_if_smtp_uses_alias_or_empty_identity() {
    let config = account(
        None,
        "smtps://opaque-token@smtp.example.org",
        "imaps://jazz%40example.org@imap.example.org",
    );
    assert_eq!(sender_from_account(&config), "jazz@example.org");
}
