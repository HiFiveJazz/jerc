use super::*;

#[test]
fn cached_global_search_retains_account_folder_and_identity() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.open_global_view(true);
    assert_eq!(app.global_view.as_ref().unwrap().rows.len(), 5);
    app.global_view.as_mut().unwrap().query = String::from("message 3");
    app.refresh_global_view();
    let hits = &app.global_view.as_ref().unwrap().rows;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].mailbox, "INBOX");
    assert_eq!(hits[0].account, 0);
    assert_eq!(hits[0].generation, Some(CacheIdentity::Imap(100)));
}

#[test]
fn global_search_filters_as_you_type_and_toggles_back() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.open_global_view(false);
    assert!(app.global_view.as_ref().unwrap().editing);
    for ch in "message 3".chars() {
        app.handle_global_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(app.global_view.as_ref().unwrap().rows.len(), 1);
    app.handle_global_key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT));
    assert!(app.global_view.is_none());
    assert_eq!(app.account().unwrap().current_mailbox.as_deref(), Some("INBOX"));
}
