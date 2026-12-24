use super::*;

fn copyuid(source: &[u32], destination: &[u32]) -> ImapCopyUid {
    let ranges = |uids: &[u32]| {
        uids.iter()
            .map(|&uid| {
                let uid = NonZeroU32::new(uid).unwrap();
                uid..=uid
            })
            .collect()
    };
    ImapCopyUid {
        uid_validity: 42,
        source: ranges(source),
        destination: ranges(destination),
    }
}

#[test]
fn undo_receipt_requires_complete_unique_copyuid_mapping() {
    let requested = HashSet::from([1, 2]);
    assert_eq!(
        verified_copyuid(&requested, Some(copyuid(&[1, 2], &[10, 11]))),
        Some(vec![
            MessageId("imap-uid:42:10".into()),
            MessageId("imap-uid:42:11".into()),
        ])
    );
    assert!(verified_copyuid(&requested, Some(copyuid(&[1], &[10]))).is_none());
    assert!(verified_copyuid(&requested, Some(copyuid(&[1, 2], &[10, 10]))).is_none());
    assert!(verified_copyuid(&requested, Some(copyuid(&[1, 3], &[10, 11]))).is_none());
    assert!(verified_copyuid(&requested, Some(copyuid(&[1, 1], &[10, 11]))).is_none());
    assert!(verified_copyuid(&requested, None).is_none());
}

#[test]
fn undo_receipt_rejects_huge_copyuid_ranges_before_expansion() {
    let requested = HashSet::from([1, 2]);
    let range = NonZeroU32::MIN..=NonZeroU32::MAX;
    let receipt = ImapCopyUid {
        uid_validity: 42,
        source: vec![range.clone()],
        destination: vec![range],
    };
    assert!(verified_copyuid(&requested, Some(receipt)).is_none());
}
