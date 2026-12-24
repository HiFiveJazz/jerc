use super::selected_idle_mailbox;
use crate::model::{Mailbox, MailboxRole};

#[test]
fn only_active_connected_non_inbox_mailbox_is_watched() {
    let folders = vec![
        Mailbox::new("INBOX", MailboxRole::Inbox),
        Mailbox::new("Drafts", MailboxRole::Drafts),
    ];
    assert_eq!(
        selected_idle_mailbox(true, true, Some("Drafts"), &folders),
        Some("Drafts")
    );
    assert_eq!(
        selected_idle_mailbox(false, true, Some("Drafts"), &folders),
        None
    );
    assert_eq!(
        selected_idle_mailbox(true, false, Some("Drafts"), &folders),
        None
    );
    assert_eq!(
        selected_idle_mailbox(true, true, Some("INBOX"), &folders),
        None
    );
    assert_eq!(
        selected_idle_mailbox(true, true, Some("Missing"), &folders),
        None
    );
    assert_eq!(selected_idle_mailbox(true, true, None, &folders), None);
}
