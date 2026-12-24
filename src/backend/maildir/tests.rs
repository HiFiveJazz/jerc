use super::{flags_from_filename, role_for_name};
use crate::model::{MailboxRole, MessageFlags};

#[test]
fn detects_maildir_flags() {
    for filename in ["abc:2,RS", "abc!2,RS"] {
        let flags = flags_from_filename(filename);
        assert!(flags.contains(MessageFlags::SEEN));
        assert!(flags.contains(MessageFlags::ANSWERED));
    }
}

#[test]
fn guesses_common_roles() {
    assert_eq!(role_for_name("INBOX"), MailboxRole::Inbox);
    assert_eq!(role_for_name("Sent Items"), MailboxRole::Sent);
    assert_eq!(role_for_name("Archive/2026"), MailboxRole::Archive);
}
#[cfg(unix)]
#[test]
fn new_maildir_message_is_private_from_creation() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("message");
    super::write_private_new(&path, b"private data").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"private data");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(super::write_private_new(&path, b"overwrite").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"private data");
}
