use super::*;
use crate::model::MessageFlags;

fn msg(id: &str, mid: &str, refs: &str, native: Option<&str>, time: i64) -> MessageSummary {
    let headers =
        format!("Subject: Same subject\r\nMessage-ID: <{mid}>\r\nReferences: {refs}\r\n\r\n");
    let mut m = crate::mail::parse_summary(
        MessageId(id.into()),
        headers.as_bytes(),
        0,
        MessageFlags::empty(),
    )
    .unwrap();
    m.thread_id = native.map(str::to_owned);
    m.timestamp = time;
    m
}

#[test]
fn inline_projection_reuses_rows_and_invalidates_on_expansion_and_header_changes() {
    let mut messages = vec![msg("a", "a", "", None, 1), msg("b", "b", "<a>", None, 2)];
    let mut index = LocalThreadIndex::default();
    let mut expanded = HashSet::new();
    let extra = HashSet::new();
    let first = index.inline_rows(&messages, &expanded, &extra, &HashSet::new());
    let indices = index.inline_indices(&messages, &expanded, &extra, &HashSet::new());
    assert!(Arc::ptr_eq(
        &first,
        &index.inline_rows(&messages, &expanded, &extra, &HashSet::new())
    ));
    assert!(Arc::ptr_eq(
        &indices,
        &index.inline_indices(&messages, &expanded, &extra, &HashSet::new())
    ));
    assert_eq!(first.len(), 1);
    expanded.insert(messages[0].id.clone());
    let opened = index.inline_rows(&messages, &expanded, &extra, &HashSet::new());
    assert_eq!(opened.len(), 2);
    assert!(!Arc::ptr_eq(&first, &opened));
    messages.push(msg("c", "c", "", None, 3));
    let changed = index.inline_rows(&messages, &expanded, &extra, &HashSet::new());
    assert_eq!(changed.len(), 3);
    assert!(!Arc::ptr_eq(&opened, &changed));
}

#[test]
fn hidden_thread_representative_promotes_surviving_message() {
    let messages = vec![msg("a", "a", "", None, 1), msg("b", "b", "<a>", None, 2)];
    let mut index = LocalThreadIndex::default();
    let expanded = HashSet::new();
    let extra = HashSet::new();
    let hidden = HashSet::from([messages[0].id.clone()]);
    assert_eq!(
        index
            .inline_rows(&messages, &expanded, &extra, &hidden)
            .as_slice(),
        &[(1, ThreadRow::Plain)]
    );
    assert_eq!(
        index
            .inline_indices(&messages, &expanded, &extra, &hidden)
            .as_slice(),
        &[1]
    );
    assert_eq!(
        index
            .inline_rows(&messages, &expanded, &extra, &HashSet::new())
            .as_slice(),
        &[(0, ThreadRow::Collapsed(2))]
    );
}

#[test]
fn missing_ancestor_and_cycles_are_safe_and_subject_is_not_identity() {
    let messages = vec![
        msg("a", "a", "<missing> <b>", None, 1),
        msg("b", "b", "<missing> <a>", None, 2),
        msg("c", "c", "", None, 3),
    ];
    assert_eq!(
        visible_indices(&messages, &LocalThreadView::Collapsed),
        vec![0, 2]
    );
    assert_eq!(
        visible_indices(
            &messages,
            &LocalThreadView::Conversation(MessageId("a".into()))
        ),
        vec![1, 0]
    );
}

#[test]
fn native_id_wins_and_conflicts_do_not_merge() {
    let messages = vec![
        msg("a", "a", "", Some("one"), 1),
        msg("b", "b", "<a>", Some("two"), 2),
        msg("c", "c", "<a>", None, 3),
        msg("d", "d", "", Some("one"), 4),
    ];
    assert_eq!(
        visible_indices(&messages, &LocalThreadView::Collapsed),
        vec![0, 1, 2]
    );
    assert_eq!(
        visible_indices(
            &messages,
            &LocalThreadView::Conversation(MessageId("a".into()))
        ),
        vec![3, 0]
    );
}

#[test]
fn cached_counts_and_representatives_follow_native_membership_changes() {
    let mut messages = vec![msg("a", "a", "", None, 2), msg("b", "b", "", None, 1)];
    let mut index = LocalThreadIndex::default();
    assert_eq!(index.member_counts(&messages), &[1, 1]);
    messages[0].thread_id = Some("one".into());
    messages[1].thread_id = Some("one".into());
    assert_eq!(index.member_counts(&messages), &[2, 2]);
    assert_eq!(index.representative(&messages, 1), Some(0));
    assert_eq!(
        index.visible_indices(&messages, &LocalThreadView::Collapsed),
        vec![0]
    );
    messages.remove(0);
    assert_eq!(index.member_counts(&messages), &[1]);
}

#[test]
fn local_reply_joins_one_known_native_conversation() {
    let messages = vec![
        msg("a", "a", "", Some("one"), 1),
        msg("b", "b", "<a>", None, 2),
        msg("c", "c", "", Some("one"), 3),
    ];
    assert_eq!(
        visible_indices(&messages, &LocalThreadView::Collapsed),
        vec![0]
    );
    assert_eq!(
        visible_indices(
            &messages,
            &LocalThreadView::Conversation(MessageId("b".into()))
        ),
        vec![2, 1, 0]
    );
}
