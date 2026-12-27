use super::*;
#[test]
fn native_imap_search_escapes_and_combines_filters() {
    assert_eq!(
        imap_criteria(
            r#"from:alice subject:"project update" is:unread after:2026-01-01 a\b"#,
            false, false
        )
        .unwrap(),
        "FROM \"alice\" SUBJECT \"project update\" UNSEEN SINCE 01-Jan-2026 TEXT \"a\\\\b\""
    );
    assert!(imap_criteria("subject:hi\r\nLOGOUT", false, false).is_err());
    assert!(imap_criteria("has:attachment", false, false).is_err());
    assert!(imap_criteria("gmail:foo", false, false).is_err());
    assert_eq!(
        imap_criteria("gmail:\"in:anywhere has:attachment\"", true, false).unwrap(),
        "X-GM-RAW \"in:anywhere has:attachment\""
    );
}

#[test]
fn unicode_search_literals_use_utf8_byte_lengths() {
    assert_eq!(
        imap_criteria("subject:日本語 café", false, true).unwrap(),
        "SUBJECT {9+}\r\n日本語 TEXT {5+}\r\ncafé"
    );
    assert!(imap_criteria("日本語", false, false).is_err());
    assert!(imap_criteria("日本語\r\nLOGOUT", false, true).is_err());
}
