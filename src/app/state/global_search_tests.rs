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
