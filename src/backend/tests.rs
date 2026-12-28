use super::{
    BackendKind, ImapSource, JmapSource, Pop3Source, maildir_path_from_source, redact_source,
};

#[test]
fn parses_maildir_source() {
    assert_eq!(
        maildir_path_from_source("maildir:///tmp/mail").unwrap(),
        std::path::PathBuf::from("/tmp/mail")
    );
}

#[test]
fn recognizes_imap_schemes() {
    assert!(ImapSource::supports("imaps://user@example.com"));
    assert!(ImapSource::supports("imaps+oauthbearer://user@example.com"));
    assert!(!ImapSource::supports("smtp://user@example.com"));
}

#[test]
fn recognizes_additional_secure_backends() {
    assert!(JmapSource::supports("jmaps://hi@example.org"));
    assert!(Pop3Source::supports("pop3s://hi@example.org"));
    assert!(Pop3Source::supports("pop3+starttls://hi@example.org"));
    assert!(!Pop3Source::supports("pop3://hi@example.org"));
    assert!(!JmapSource::supports("jmap://hi@example.org"));
    for source in [
        "jmaps://hi:secret@example.org",
        "pop3s://hi:secret@example.org",
    ] {
        assert!(!redact_source(source).contains("secret"));
    }
}

#[test]
fn shared_backend_kind_selects_correct_cache_policy() {
    for (source, kind, cached) in [
        ("imaps+xoauth2://user@example.org", BackendKind::Imap, true),
        ("jmaps+bearer://user@example.org", BackendKind::Jmap, true),
        ("graph", BackendKind::Graph, true),
        ("pop3+starttls://user@example.org", BackendKind::Pop3, false),
        ("maildir:///tmp/mail", BackendKind::Maildir, false),
    ] {
        assert_eq!(BackendKind::from_source(source), Some(kind));
        assert_eq!(kind.persistent_remote_cache(), cached);
    }
    assert_eq!(BackendKind::from_source("smtp://user@example.org"), None);
}

#[test]
fn debug_sources_do_not_expose_passwords() {
    let jmap = JmapSource::parse("jmaps://user:secret-password@example.org").unwrap();
    let pop3 = Pop3Source::parse("pop3s://user:secret-password@example.org").unwrap();
    assert!(!format!("{jmap:?}").contains("secret-password"));
    assert!(!format!("{pop3:?}").contains("secret-password"));
}

#[test]
fn source_redaction_never_keeps_secret_material() {
    let source = "imaps+oauthbearer://user%40example.com:refresh%20token@imap.example.com:993?client_id=abc&client_secret=super-secret&token_endpoint=https%3A%2F%2Foauth.example.com%2Ftoken";
    let redacted = redact_source(source);
    assert!(redacted.contains("user@example.com"));
    assert!(redacted.contains("imap.example.com:993"));
    assert!(!redacted.contains("refresh"));
    assert!(!redacted.contains("client_secret"));
    assert!(!redacted.contains("super-secret"));
    assert!(!redacted.contains("client_id"));
}
