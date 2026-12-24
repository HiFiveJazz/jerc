use super::*;

#[test]
fn notification_baseline_is_live_and_ignores_stale_observations() {
    let mut notices = InboxNotifications::default();
    assert_eq!(notices.observe("INBOX", 500, true, 100, 1), None);
    assert_eq!(
        notices.observe("INBOX", 502, true, 110, 2),
        Some((2, 100, 110))
    );
    assert_eq!(notices.observe("INBOX", 400, true, 115, 1), None);
    assert_eq!(notices.observe("INBOX", 502, true, 120, 3), None);
    assert_eq!(notices.observe("INBOX", 510, false, 130, 4), None);
    assert_eq!(
        notices.observe("INBOX", 511, true, 140, 5),
        Some((1, 130, 140))
    );
    assert_eq!(notices.observe("Other Inbox", 900, true, 150, 6), None);
    notices.reset();
    assert_eq!(notices.observe("Other Inbox", 950, true, 160, 7), None);
    assert_eq!(
        notices.observe("Other Inbox", 951, true, 170, 8),
        Some((1, 160, 170))
    );
}

#[test]
fn identity_observation_detects_constant_count_and_rejects_stale_generation() {
    use crate::backend::{InboxCheck, InboxCheckpoint};
    let mut notices = InboxNotifications::default();
    let check = |next, count| InboxCheck {
        checkpoint: Some(InboxCheckpoint::Imap { validity: 1, next }),
        count,
        candidate: (count > 0).then(|| MessageId("imap-uid:1:10".into())),
    };
    assert!(
        notices
            .observe_check("INBOX", 10, true, 100, 1, Some(check(10, 0)))
            .is_none()
    );
    assert_eq!(
        notices.observe_check("INBOX", 10, true, 101, 2, Some(check(11, 1))),
        Some((1, Some(MessageId("imap-uid:1:10".into())), 101))
    );
    assert!(
        notices
            .observe_check("INBOX", 11, true, 102, 1, Some(check(12, 1)))
            .is_none()
    );
    assert!(
        notices
            .observe_check("INBOX", 11, true, 103, 3, Some(check(11, 0)))
            .is_none()
    );
    notices.reset();
    assert!(
        notices
            .observe_check("INBOX", 12, true, 104, 4, Some(check(12, 1)))
            .is_none()
    );
    assert!(
        notices
            .observe_check("INBOX", 100, true, 105, 5, Some(InboxCheck::default()))
            .is_none()
    );
    assert_eq!(
        notices.observe_check("INBOX", 101, true, 106, 6, Some(InboxCheck::default())),
        Some((1, None, 106))
    );
}

#[test]
fn notification_previews_are_single_use_bounded_and_expire() {
    let mut notices = InboxNotifications::default();
    notices.start_preview(1, 100);
    notices.start_preview(2, 101);
    assert!(!notices.finish_preview(99, 102));
    assert!(notices.finish_preview(2, 102));
    assert!(!notices.finish_preview(2, 102));
    assert!(!notices.finish_preview(1, 161));
    notices.start_preview(3, 200);
    assert!(!notices.finish_preview(3, 199));
    notices.start_preview(4, 210);
    notices.clear_pending();
    assert!(!notices.finish_preview(4, 211));
    notices.start_preview(5, 220);
    notices.reset();
    assert!(!notices.finish_preview(5, 221));
    for id in 6..50 {
        notices.start_preview(id, 230);
    }
    assert_eq!(notices.pending.len(), 16);
    assert!(!notices.finish_preview(6, 231));
    assert!(notices.finish_preview(49, 231));
}

#[test]
fn notification_preview_identity_is_not_reused() {
    let mut notices = InboxNotifications::default();
    let id = MessageId("imap-uid:123:9".into());
    assert!(notices.first_preview(id.clone()));
    assert!(!notices.first_preview(id));
    assert!(notices.first_preview(MessageId("imap-uid:456:9".into())));
    for i in 10..100 {
        assert!(notices.first_preview(MessageId(format!("imap-uid:123:{i}"))));
    }
    assert_eq!(notices.previewed.len(), 32);
}

#[test]
fn cached_counts_do_not_skip_status_or_trigger_startup_notifications() {
    let mut queue = MailboxStatusQueue::default();
    queue.enqueue("INBOX".into(), StatusReason::Reconcile);
    queue.enqueue("INBOX".into(), StatusReason::Refresh);
    queue.retain_mailboxes(&[known("INBOX", true)]);
    let request = queue.pop_ready(&[known("INBOX", true)]).unwrap();
    assert_eq!(request.reason, StatusReason::Reconcile);
    queue.start(10, request);
    queue.reset_connection();
    assert!(queue.finish(10).is_none());
    let request = queue.pop_ready(&[known("INBOX", true)]).unwrap();
    assert_eq!(request.reason, StatusReason::Reconcile);
    queue.start(11, request);
    // An arrival during reconciliation still merits a later refresh.
    queue.enqueue("INBOX".into(), StatusReason::Refresh);
    assert_eq!(queue.finish(11).unwrap().reason, StatusReason::Reconcile);
    assert_eq!(
        queue.pop_ready(&[known("INBOX", true)]).unwrap().reason,
        StatusReason::Refresh
    );
}

#[test]
fn reconcile_requests_for_removed_folders_are_discarded() {
    let mut queue = MailboxStatusQueue::default();
    queue.enqueue("Deleted".into(), StatusReason::Reconcile);
    queue.retain_mailboxes(&[known("INBOX", true)]);
    assert!(queue.pop_ready(&[known("INBOX", true)]).is_none());
}

#[test]
fn periodic_status_fallback_includes_only_inbox_and_active_folder() {
    let folders = vec![
        Mailbox::new("INBOX", MailboxRole::Inbox),
        Mailbox::new("Drafts", MailboxRole::Drafts),
        Mailbox::new("Sent", MailboxRole::Sent),
    ];
    assert_eq!(periodic_status_targets(&folders, None), vec!["INBOX"]);
    assert_eq!(
        periodic_status_targets(&folders, Some("INBOX")),
        vec!["INBOX"]
    );
    assert_eq!(
        periodic_status_targets(&folders, Some("Drafts")),
        vec!["INBOX", "Drafts"]
    );
    assert_eq!(
        periodic_status_targets(&folders, Some("Deleted")),
        vec!["INBOX"]
    );
    assert_eq!(
        periodic_status_targets(&folders[..1], Some("Drafts")),
        vec!["INBOX"]
    );
}

fn known(name: &str, counts_known: bool) -> Mailbox {
    // Use the same mailbox constructor/parser as the rest of the test suite.
    Mailbox {
        name: name.to_owned(),
        role: MailboxRole::Inbox,
        total: 0,
        unread: 0,
        counts_known,
    }
}

#[test]
fn idle_burst_stays_bounded_and_upgrades_initial_status() {
    let mut queue = MailboxStatusQueue::default();
    queue.enqueue("INBOX".into(), StatusReason::Initial);
    for _ in 0..10_000 {
        queue.enqueue("INBOX".into(), StatusReason::Refresh);
    }
    assert_eq!(queue.pending.len(), 1);
    assert_eq!(
        queue.pop_ready(&[known("INBOX", true)]).unwrap().reason,
        StatusReason::Refresh
    );
}

#[test]
fn arrival_during_inflight_status_is_rechecked_and_stale_ids_ignored() {
    let mut queue = MailboxStatusQueue::default();
    queue.enqueue("INBOX".into(), StatusReason::Initial);
    let request = queue.pop_ready(&[known("INBOX", false)]).unwrap();
    queue.start(42, request);
    queue.enqueue("INBOX".into(), StatusReason::Refresh);
    assert!(queue.finish(41).is_none());
    assert!(queue.busy());
    assert_eq!(queue.finish(42).unwrap().reason, StatusReason::Initial);
    assert_eq!(
        queue.pop_ready(&[known("INBOX", true)]).unwrap().reason,
        StatusReason::Refresh
    );
    assert!(!queue.busy());
}

#[test]
fn initial_count_requests_are_discarded_after_counts_become_known() {
    let mut queue = MailboxStatusQueue::default();
    queue.enqueue("INBOX".into(), StatusReason::Initial);
    assert!(queue.pop_ready(&[known("INBOX", true)]).is_none());
    queue.enqueue("removed".into(), StatusReason::Refresh);
    queue.retain_mailboxes(&[known("INBOX", true)]);
    assert!(queue.pending.is_empty());
}

#[test]
fn pending_refresh_keeps_precedence_over_requeued_initial_count() {
    let mut queue = MailboxStatusQueue::default();
    queue.enqueue("INBOX".into(), StatusReason::Refresh);
    queue.enqueue("INBOX".into(), StatusReason::Initial);
    assert_eq!(queue.pending.len(), 1);
    assert_eq!(
        queue.pop_ready(&[known("INBOX", true)]).unwrap().reason,
        StatusReason::Refresh
    );
}
