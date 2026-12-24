use super::*;
#[test]
fn native_imap_search_escapes_and_combines_filters() {
    assert_eq!(
        imap_criteria(
            r#"from:alice subject:"project update" is:unread after:2026-01-01 a\b"#,
            false
        )
        .unwrap(),
        "FROM \"alice\" SUBJECT \"project update\" UNSEEN SINCE 01-Jan-2026 TEXT \"a\\\\b\""
    );
    assert!(imap_criteria("subject:hi\r\nLOGOUT", false).is_err());
    assert!(imap_criteria("has:attachment", false).is_err());
    assert!(imap_criteria("gmail:foo", false).is_err());
    assert_eq!(
        imap_criteria("gmail:\"in:anywhere has:attachment\"", true).unwrap(),
        "X-GM-RAW \"in:anywhere has:attachment\""
    );
}
