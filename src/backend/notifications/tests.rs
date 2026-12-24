use super::*;
#[test]
fn ids_detect_replacement_and_ignore_removals_and_renames() {
    let make = |entries: &[(&str, &str)]| {
        entries
            .iter()
            .map(|(key, id)| (key.to_string(), MessageId(id.to_string())))
            .collect()
    };
    let first = InboxCheck::ids(None, make(&[("a", "new/a"), ("b", "new/b")]));
    assert_eq!(first.count, 0);
    let next = InboxCheck::ids(
        first.checkpoint.as_ref(),
        make(&[("b", "cur/b:2,S"), ("c", "new/c")]),
    );
    assert_eq!(next.count, 1);
    assert_eq!(next.candidate, Some(MessageId("new/c".into())));
    assert_eq!(
        InboxCheck::ids(next.checkpoint.as_ref(), make(&[("b", "cur/b:2,S")])).count,
        0
    );
    assert!(
        InboxCheck::ids(
            None,
            (0..=MAX_TRACKED_IDS)
                .map(|i| (i.to_string(), MessageId(i.to_string())))
                .collect()
        )
        .checkpoint
        .is_none()
    );
}
