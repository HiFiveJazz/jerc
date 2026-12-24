use super::*;
#[test]
fn gmail_label_snapshot_requires_complete_uid_identity_and_preserves_quoted_labels() {
    let requested = HashSet::from([4]);
    let lines =
        [r#"* 1 FETCH (UID 4 X-GM-MSGID 99 X-GM-LABELS (\Inbox "Work (2026)" Project))"#];
    assert_eq!(
        gmail_label_snapshot(&lines, &requested).unwrap(),
        vec![(
            99u64,
            vec![
                "Project".to_owned(),
                "Work (2026)".to_owned(),
                "\\Inbox".to_owned()
            ]
        )]
    );
    assert!(gmail_label_snapshot(&lines, &HashSet::from([5])).is_err());
    assert!(
        gmail_label_snapshot(
            &["* 1 FETCH (UID 4 X-GM-MSGID 99 X-GM-LABELS ({8}))"],
            &requested
        )
        .is_err()
    );
}

#[test]
fn nested_rfc_groups_and_invalid_responses() {
    assert_eq!(
        references_groups(&["* THREAD (2)(3 6 (4 23)(44 7 96))"]).unwrap(),
        vec![vec![2], vec![3, 6, 4, 23, 44, 7, 96]]
    );
    for invalid in [
        "* THREAD (1)(1)",
        "* THREAD (0)",
        "* THREAD (2",
        "* THREAD 3",
        "* THREAD (4294967296)",
    ] {
        assert!(references_groups(&[invalid]).is_err());
    }
}
#[test]
fn gmail_ids_are_unsigned_64_bit_and_field_order_independent() {
    let groups = gmail_groups(&[
        "* 1 FETCH (UID 42 X-GM-THRID 18446744073709551615)",
        "* 2 FETCH (X-GM-THRID 18446744073709551615 UID 43)",
        "* 3 FETCH (FLAGS (\\Seen))",
    ])
    .unwrap();
    assert_eq!(groups[&u64::MAX], vec![42, 43]);
    assert!(gmail_groups(&["* 1 FETCH (UID 42 X-GM-THRID 0)"]).is_err());
    assert_eq!(search_uids(&["* SEARCH 42 43"]).unwrap(), vec![42, 43]);
}
#[test]
fn raw_completion_is_not_inferred_from_untagged_data() {
    assert!(checked_response(&[b"* THREAD (1)\r\n".to_vec()]).is_err());
    assert!(checked_response(&[b"jercThread NO rejected\r\n".to_vec()]).is_err());
    let response = vec![
        b"* CAPABILITY IMAP4rev1 thread=references X-GM-EXT-1\r\n".to_vec(),
        b"jercThread OK done\r\n".to_vec(),
    ];
    assert_eq!(
        capabilities(&checked_response(&response).unwrap()),
        (true, true)
    );
}
