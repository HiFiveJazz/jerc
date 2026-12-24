use super::*;
#[test]
fn search_is_mailbox_scoped_and_combines_filters() {
    let filter = search_filter(
        "inbox",
        "from:alice subject:\"project update\" is:unread has:attachment hello world",
    )
    .unwrap();
    assert_eq!(
        filter,
        json!({"operator":"AND","conditions":[{"inMailbox":"inbox"},{"from":"alice"},{"subject":"project update"},{"notKeyword":"$seen"},{"hasAttachment":true},{"text":"hello world"}]})
    );
}
#[test]
fn malformed_filters_are_rejected() {
    assert!(search_filter("inbox", "subject:\"open").is_err());
    assert!(search_filter("inbox", "before:2026-02-30").is_err());
    assert!(search_filter("inbox", "from:").is_err());
}
