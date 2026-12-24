use super::*;

#[test]
fn reset_cancels_inflight_and_preserves_refresh_for_later() {
    let mut queue = MailboxStatusQueue::default();
    queue.start(
        100,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Initial,
        },
    );
    queue.reset_connection();
    assert!(!queue.busy());
    assert!(queue.finish(100).is_none());
    let recovered = queue
        .pop_ready(&[Mailbox {
            name: "INBOX".into(),
            role: MailboxRole::Inbox,
            total: 1,
            unread: 0,
            counts_known: true,
        }])
        .unwrap();
    assert_eq!(recovered.reason, StatusReason::Refresh);
}

#[test]
fn reset_is_idempotent_and_does_not_duplicate_pending_refresh() {
    let mut queue = MailboxStatusQueue::default();
    queue.enqueue("INBOX".into(), StatusReason::Refresh);
    queue.start(
        101,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Initial,
        },
    );
    queue.reset_connection();
    queue.reset_connection();
    assert_eq!(queue.pending.len(), 1);
    assert_eq!(queue.pending[0].reason, StatusReason::Refresh);
}

#[test]
fn late_completion_after_reset_does_not_evict_new_inflight_request() {
    let mut queue = MailboxStatusQueue::default();
    queue.start(
        102,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Refresh,
        },
    );
    queue.reset_connection();
    let request = queue
        .pop_ready(&[Mailbox {
            name: "INBOX".into(),
            role: MailboxRole::Inbox,
            total: 1,
            unread: 0,
            counts_known: true,
        }])
        .unwrap();
    queue.start(103, request);
    assert!(queue.finish(102).is_none());
    assert!(queue.busy());
    assert!(queue.finish(103).is_some());
}
