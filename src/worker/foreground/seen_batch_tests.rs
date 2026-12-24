use super::*;

#[test]
fn seen_batch_stops_at_opposite_flag_and_other_mailbox() {
    let seen = |mailbox: &str, id: &str, seen| {
        Action::new(ActionKind::SetSeen {
            mailbox: mailbox.into(),
            id: MessageId(id.into()),
            seen,
        })
    };
    let first = seen("INBOX", "1", true);
    let pending = VecDeque::from([
        seen("INBOX", "2", true),
        seen("INBOX", "1", false),
        seen("INBOX", "3", true),
    ]);
    assert_eq!(
        seen_batch_ids(&first, &pending),
        vec![MessageId("1".into()), MessageId("2".into())]
    );
    let pending = VecDeque::from([seen("Archive", "2", true)]);
    assert!(seen_batch_ids(&first, &pending).is_empty());
}
