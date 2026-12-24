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
fn legacy_ack_file_without_timestamps_is_still_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.json");
    let id = key_digest("connection:Burner:1");
    std::fs::write(&path, format!(r#"{{"version":1,"keys":["{id}"]}}"#)).unwrap();
    let (keys, first_seen) = NoticeAcknowledgments::for_test(path.clone())
        .read_state()
        .unwrap();
    assert!(keys.contains(&id));
    assert!(first_seen.is_empty());
    let mut now = HashMap::new();
    now.insert(id.clone(), 123456);
    NoticeAcknowledgments::for_test(path)
        .save_state(&keys, &now)
        .unwrap();
    assert_eq!(
        now,
        NoticeAcknowledgments::for_test(dir.path().join("old.json"))
            .read_state()
            .unwrap()
            .1
    );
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
fn valid_oversized_legacy_file_can_be_compacted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ack.json");
    let keys: Vec<_> = (0..MAX_KEYS)
        .map(|index| key_digest(&format!("legacy:{index}")))
        .collect();
    let first_seen = keys
        .iter()
        .map(|key| (key.clone(), 1_797_600_000_000))
        .collect();
    let file = FileFormat {
        version: VERSION,
        keys: keys.clone(),
        first_seen,
    };
    let bytes = serde_json::to_vec(&file).unwrap();
    assert!(bytes.len() as u64 > MAX_FILE_BYTES);
    assert!((bytes.len() as u64) <= MAX_LEGACY_FILE_BYTES);
    fs::write(&path, bytes).unwrap();

    let store = NoticeAcknowledgments::for_test(path.clone());
    let (loaded, seen) = store.read_state().unwrap();
    assert_eq!(loaded.len(), MAX_KEYS);
    assert_eq!(seen.len(), MAX_KEYS);

    let active = HashSet::from([keys[0].clone()]);
    let timestamps = HashMap::from([(keys[0].clone(), seen[&keys[0]])]);
    store.save_state(&active, &timestamps).unwrap();
    assert!(fs::metadata(&path).unwrap().len() <= MAX_FILE_BYTES);
    assert_eq!(store.read_state().unwrap(), (active, timestamps));
}
