use super::*;

#[test]
fn acknowledgment_round_trip_preserves_only_digests_and_file_privacy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices").join("ack.json");
    let store = NoticeAcknowledgments::for_test(path.clone());
    let secret = "review-mutation:Burner:INBOX:1:4225";
    let expected = HashSet::from([key_digest(secret)]);
    store.save(&expected).unwrap();
    assert_eq!(store.read().unwrap(), expected);
    assert!(!std::fs::read_to_string(&path).unwrap().contains(secret));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn corrupt_acknowledgments_cannot_hide_notices() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.json");
    std::fs::write(&path, b"not-json").unwrap();
    let store = NoticeAcknowledgments::for_test(path);
    assert!(store.read().is_err());
}

#[test]
fn oversized_acknowledgment_save_preserves_previous_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ack.json");
    let store = NoticeAcknowledgments::for_test(path.clone());
    let original = HashSet::from([key_digest("original")]);
    store.save(&original).unwrap();
    let before = fs::read(&path).unwrap();

    let keys: HashSet<_> = (0..MAX_KEYS)
        .map(|index| key_digest(&format!("notice:{index}")))
        .collect();
    let seen = keys
        .iter()
        .map(|key| (key.clone(), 1_797_600_000_000))
        .collect();
    assert!(store.save_state(&keys, &seen).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(store.read().unwrap(), original);
}

#[test]
fn oversized_acknowledgment_file_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ack.json");
    let keys: Vec<_> = (0..MAX_KEYS)
        .map(|index| key_digest(&format!("notice:{index}")))
        .collect();
    let first_seen = keys
        .iter()
        .map(|key| (key.clone(), 1_797_600_000_000))
        .collect();
    let bytes = serde_json::to_vec(&FileFormat {
        version: VERSION,
        keys,
        first_seen,
    })
    .unwrap();
    assert!(bytes.len() as u64 > MAX_FILE_BYTES);
    fs::write(&path, bytes).unwrap();
    assert!(NoticeAcknowledgments::for_test(path).read_state().is_err());
}
