use super::*;

// Pass 5: exercise the shared state paths without a live IMAP account.
pub(super) fn local_account_fixture() -> (tempfile::TempDir, super::App) {
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    (root, super::App::new(&config, vec![worker]))
}

// Use an unverified cached IMAP generation to test deterministic optimistic
// flags and journal entries without a worker racing the UI assertions.
pub(super) fn bulk_seen_fixture() -> (tempfile::TempDir, super::App) {
    use crate::model::{Mailbox, MailboxRole};
    let (root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.threading_enabled = false;
    account.local_thread_view = None;
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(100));
    account.unverified_mailboxes.insert("INBOX".into());
    for index in 1..=5 {
        let raw = format!("From: Test <test@example.org>\r\nSubject: Message {index}\r\n\r\nBody");
        let mut flags = MessageFlags::empty();
        flags.set(MessageFlags::SEEN, index == 2 || index == 5);
        account.messages.push(
            crate::mail::parse_summary(
                MessageId(format!("imap-uid:100:{index}")),
                raw.as_bytes(),
                raw.len() as u64,
                flags,
            )
            .unwrap(),
        );
    }
    let mut folder = Mailbox::new("INBOX", MailboxRole::Inbox);
    folder.total = 5;
    folder.unread = 3;
    folder.counts_known = true;
    account.mailboxes = vec![folder];
    (root, app)
}
