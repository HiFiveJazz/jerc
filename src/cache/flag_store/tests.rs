use super::*;

#[test]
fn flag_intents_survive_restart_and_clear() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("flags.json");
    let (store, entries) = FlagStore::open_path(path.clone());
    assert!(entries.is_empty());
    let intent = FlagIntent {
        mailbox: "INBOX".into(),
        identity: CacheIdentity::Imap(42),
        ids: vec![MessageId("imap-uid:42:1".into())],
        color: Some(FlagColor::Orange),
    };
    store.save(std::slice::from_ref(&intent)).unwrap();
    let (restored, entries) = FlagStore::open_path(path.clone());
    assert_eq!(entries, vec![intent]);
    restored.save(&[]).unwrap();
    assert!(FlagStore::open_path(path).1.is_empty());
}

#[test]
fn corrupt_journal_is_not_overwritten() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("flags.json");
    fs::write(&path, b"invalid").unwrap();
    let (store, _) = FlagStore::open_path(path.clone());
    assert!(store.save(&[]).is_err());
    assert_eq!(fs::read(path).unwrap(), b"invalid");
}
