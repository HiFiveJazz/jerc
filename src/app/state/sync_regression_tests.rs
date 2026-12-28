//! Reconnect lifecycle regression tests. All requests are correlated by ID;
//! tests deliberately deliver stale, failed and out-of-order worker events.

use super::account_sync::StatusRequest;
use super::*;
use crate::model::{Capabilities, Mailbox, MailboxRole, MessageFlags, MessageId, MessagePage};
use crate::worker::{RuntimeEvent, WorkerEvent, WorkerEventKind, WorkerHandle};
use std::sync::mpsc::{Receiver, sync_channel};

fn fixture() -> (tempfile::TempDir, App, Receiver<RuntimeEvent>) {
    let root = tempfile::tempdir().unwrap();
    for name in ["cur", "new", "tmp"] {
        std::fs::create_dir(root.path().join(name)).unwrap();
    }
    let (tx, rx) = sync_channel(128);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = Config::single_maildir("Local".into(), root.path().into());
    (root, App::new(&config, vec![worker]), rx)
}

fn event(id: u64, kind: WorkerEventKind) -> WorkerEvent {
    WorkerEvent {
        account: 0,
        request_id: id,
        kind,
    }
}

fn error(id: u64, message: &str) -> WorkerEvent {
    event(id, WorkerEventKind::Error(message.into()))
}

fn inbox() -> Mailbox {
    Mailbox {
        name: "INBOX".into(),
        role: MailboxRole::Inbox,
        total: 1,
        unread: 1,
        counts_known: true,
    }
}

fn online(app: &mut App) {
    let account = &mut app.accounts[0];
    account.capabilities = Some(Capabilities::MAILDIR);
    account.mailboxes = vec![inbox()];
    account.current_mailbox = Some("INBOX".into());
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(81));
    account.unverified_mailboxes.remove("INBOX");
}

fn cached_message(app: &mut App) -> MessageId {
    let raw = b"From: friend@example.org\r\nSubject: Safe offline message\r\n\r\nhi";
    let id = MessageId("imap-uid:81:9".into());
    app.accounts[0].messages.push(
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap(),
    );
    id
}

fn waiting_for_list(app: &mut App, id: u64) {
    online(app);
    app.accounts[0].mailbox_list_request_id = Some(id);
    app.accounts[0].mailboxes_loading = true;
}

fn waiting_for_page(app: &mut App, id: u64) {
    online(app);
    let account = &mut app.accounts[0];
    account.page_request_id = Some(id);
    account.page_inflight = Some(("INBOX".into(), 0));
    account.messages_loading = true;
}

fn page() -> MessagePage {
    MessagePage {
        messages: vec![],
        offset: 0,
        next_offset: 0,
        has_more: false,
    }
}

#[test]
fn imap_discovery_preserves_cached_counts_including_zero_and_new_folders() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 500);
    let mut archive = Mailbox::new("Archive", MailboxRole::Archive);
    archive.total = 400;
    archive.unread = 25;
    archive.counts_known = true;
    let mut sent = Mailbox::new("Sent", MailboxRole::Sent);
    sent.counts_known = true;
    app.accounts[0]
        .mailboxes
        .extend([archive, sent, Mailbox::new("Removed", MailboxRole::Other)]);
    app.handle_worker_event(event(
        500,
        WorkerEventKind::Mailboxes(vec![
            Mailbox::new("Archive", MailboxRole::Archive),
            Mailbox::new("INBOX", MailboxRole::Inbox),
            Mailbox::new("Sent", MailboxRole::Sent),
            Mailbox::new("New", MailboxRole::Other),
        ]),
    ));
    let folders = &app.accounts[0].mailboxes;
    assert_eq!(folders.len(), 4);
    assert_eq!(folders[0].name, "Archive");
    assert_eq!((folders[0].total, folders[0].unread), (400, 25));
    assert!(folders[0].counts_known);
    assert_eq!(folders[1], inbox());
    assert!(folders[2].counts_known);
    assert_eq!((folders[2].total, folders[2].unread), (0, 0));
    assert!(!folders[3].counts_known);
    assert!(!folders.iter().any(|folder| folder.name == "Removed"));
    app.accounts[0].mark_disconnected();
    assert_eq!(app.accounts[0].mailboxes[0].unread, 25);
    assert!(app.accounts[0].mailboxes[0].counts_known);
}

#[test]
fn authoritative_discovery_replaces_cached_counts_even_with_zero() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 501);
    app.accounts[0].queue_count_reconciliation("INBOX");
    let mut server = inbox();
    server.total = 0;
    server.unread = 0;
    app.handle_worker_event(event(501, WorkerEventKind::Mailboxes(vec![server.clone()])));
    assert_eq!(app.accounts[0].mailboxes, vec![server]);
    // One Inbox observation establishes the notification identity baseline.
    let account = &mut app.accounts[0];
    account.messages_loading = false;
    account.page_inflight = None;
    account.pending_bodies.clear();
    App::pump_mailbox_status(account);
    assert!(account.status_requests.busy());
}

#[test]
fn cached_status_reconciliation_updates_counts_without_new_mail_alert() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.new_mail_notifications_enabled = true;
    app.accounts[0].status_requests.start(
        502,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Reconcile,
        },
    );
    app.handle_worker_event(event(
        502,
        WorkerEventKind::MailboxStatus {
            name: "INBOX".into(),
            total: 30,
            unread: 12,
            inbox: None,
        },
    ));
    let folder = &app.accounts[0].mailboxes[0];
    assert!(folder.counts_known);
    assert_eq!((folder.total, folder.unread), (30, 12));
    assert_eq!(app.new_mail_since_launch, 0);
    assert!(app.new_mail_notices.is_empty());
}

#[test]
fn first_live_poll_and_optimistic_count_changes_do_not_announce_old_mail() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.new_mail_notifications_enabled = true;
    for (id, total) in [(60_000, 500), (60_001, 500)] {
        // A cached count, or an optimistic local mutation that temporarily
        // changes the displayed total, is not the notification baseline.
        app.accounts[0].mailboxes[0].total = 1;
        app.accounts[0].status_requests.start(
            id,
            StatusRequest {
                name: "INBOX".into(),
                reason: StatusReason::Refresh,
            },
        );
        app.handle_worker_event(event(
            id,
            WorkerEventKind::MailboxStatus {
                name: "INBOX".into(),
                total,
                unread: 10,
                inbox: None,
            },
        ));
        assert_eq!(app.new_mail_count(), 0);
        assert!(app.take_new_mail_notice().is_none());
    }
}

#[test]
fn muted_audio_still_queues_one_notice_per_detected_arrival() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].capabilities = None; // Isolate correlated count events.
    app.accounts[0].current_mailbox = None;
    app.handle_command(Command::ToggleNotificationSound);
    assert!(!app.new_mail_sound_enabled());
    assert!(app.notifications_enabled());

    for (request_id, total, arrivals) in [
        (60_020, 500, 0),
        (60_021, 501, 1),
        (60_022, 501, 0),
        (60_023, 503, 2),
    ] {
        app.accounts[0].status_requests.start(
            request_id,
            StatusRequest {
                name: "INBOX".into(),
                reason: StatusReason::Refresh,
            },
        );
        app.handle_worker_event(event(
            request_id,
            WorkerEventKind::MailboxStatus {
                name: "INBOX".into(),
                total,
                unread: 10,
                inbox: None,
            },
        ));
        app.refresh_toasts(Instant::now());
        if arrivals != 0 {
            let notice = app.take_new_mail_notice().expect("desktop notice");
            assert_eq!(notice.count, arrivals);
            assert!(
                app.toast_history_rows()[0]
                    .details
                    .contains("new message(s)")
            );
        }
        assert!(app.take_new_mail_notice().is_none());
        assert!(!app.new_mail_sound_enabled());
    }
    assert_eq!(app.new_mail_count(), 3);
    assert_eq!(app.toast_history_rows().len(), 2);
}

#[test]
fn muted_new_mail_notifications_do_not_create_toasts() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].capabilities = None;
    app.accounts[0].current_mailbox = None;
    app.new_mail_notifications_enabled = true;
    app.handle_command(Command::ToggleNotifications);
    assert!(!app.notifications_enabled());

    assert!(!app.refresh_toasts(Instant::now()));
    for (request_id, total) in [(60_030, 500), (60_031, 501)] {
        app.accounts[0].status_requests.start(
            request_id,
            StatusRequest {
                name: "INBOX".into(),
                reason: StatusReason::Refresh,
            },
        );
        app.handle_worker_event(event(
            request_id,
            WorkerEventKind::MailboxStatus {
                name: "INBOX".into(),
                total,
                unread: 10,
                inbox: None,
            },
        ));
        assert!(!app.refresh_toasts(Instant::now()));
        assert!(app.take_new_mail_notice().is_none());
    }
    assert_eq!(app.accounts[0].mailboxes[0].total, 501);
    assert_eq!(app.new_mail_count(), 0);
    assert!(!app.has_visible_toasts());
    assert!(app.toast_history_rows().is_empty());
}

#[test]
fn switching_accounts_keeps_feedback_out_of_toast_history() {
    let root = tempfile::tempdir().unwrap();
    for name in ["cur", "new", "tmp"] {
        std::fs::create_dir(root.path().join(name)).unwrap();
    }
    let mut config = Config::single_maildir("Personal".into(), root.path().into());
    let mut work = config.accounts[0].clone();
    work.name = "Work".into();
    config.accounts.push(work);

    let (tx, _rx) = sync_channel(32);
    let workers = (0..config.accounts.len())
        .map(|index| {
            WorkerHandle::spawn(
                index,
                Box::new(crate::backend::MaildirBackend::new(root.path().into())),
                None,
                None,
                tx.clone(),
            )
        })
        .collect();
    let mut app = App::new(&config, workers);
    app.select_account(1);
    assert_eq!(app.account_index, 1);
    assert_eq!(app.status.text, "account: Work");
    assert!(!app.refresh_toasts(Instant::now()));
    app.select_account(0);
    assert_eq!(app.status.text, "account: Personal");
    assert!(!app.refresh_toasts(Instant::now()));
    assert!(!app.has_visible_toasts());
    assert!(app.toast_history_rows().is_empty());
}

#[test]
fn background_send_uses_original_account_and_does_not_close_reader_on_completion() {
    let root = tempfile::tempdir().unwrap();
    for name in ["cur", "new", "tmp"] {
        std::fs::create_dir(root.path().join(name)).unwrap();
    }
    let mut config = Config::single_maildir("Personal".into(), root.path().into());
    config.accounts[0].from = Some("sender@example.org".into());
    let mut work = config.accounts[0].clone();
    work.name = "Work".into();
    work.from = Some("other@example.org".into());
    config.accounts.push(work);

    let (tx, _rx) = sync_channel(32);
    let workers = (0..config.accounts.len())
        .map(|index| {
            WorkerHandle::spawn(
                index,
                Box::new(crate::backend::MaildirBackend::new(root.path().into())),
                None,
                None, // No transport: no real network delivery in the test.
                tx.clone(),
            )
        })
        .collect();
    let mut app = App::new(&config, workers);
    online(&mut app);
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.body = "send from my original account".into();
    composer.prepare_send_preview().unwrap();
    app.composer = Some(composer);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let due = app.mail_undo_deadline().expect("undo window");
    assert!(app.composer.is_none());
    assert!(app.pending_send.is_none());

    app.select_account(1);
    assert_eq!(app.account_index, 1);
    app.refresh_toasts(Instant::now());
    assert!(
        app.visible_toasts()
            .any(|toast| toast.text.contains("switch back to undo"))
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert!(app.send_grace_deadline().is_some(), "Undo is per account");
    app.message_open = true;
    assert!(app.commit_due_mail_actions(due));
    assert!(app.send_grace_deadline().is_none());
    let (owner, request_id) = app.pending_send.expect("original account send");
    assert_eq!(owner, 0);
    assert!(app.message_open);
    app.refresh_toasts(Instant::now());
    assert!(app.visible_toasts().any(|toast| toast.text == "Sending…"));

    // Only the matching result releases the held draft. The inbox/reader
    // selected in the meantime must not be closed or switched.
    app.handle_worker_event(event(
        request_id,
        WorkerEventKind::MessageSent {
            smtp_status: "250 2.0.0 Accepted".into(),
            sent_mailbox: None,
            affected_mailboxes: vec![],
            sent_copy_saved: false,
            sent_copy_warning: None,
            sent_copy_disabled: false,
        },
    ));
    assert_eq!(app.account_index, 1);
    assert!(app.message_open);
    assert!(app.composer.is_none());
    assert!(app.detached_send.is_none());
    assert!(app.pending_send.is_none());
    app.refresh_toasts(Instant::now());
    assert!(app.visible_toasts().any(|toast| toast.text == "Email sent"));
    assert!(
        !app.visible_toasts()
            .any(|toast| toast.text.starts_with("Sending"))
    );

    // A subsequent failed transmission is also owned by its original account.
    app.select_account(0);
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.body = "do not lose this message".into();
    app.composer = Some(composer);
    app.send_composer();
    let (owner, failed_request_id) = app.pending_send.expect("second send");
    assert_eq!(owner, 0);
    app.select_account(1);
    app.handle_worker_event(error(failed_request_id, "submission result unknown"));
    assert!(app.pending_send.is_none());
    assert!(app.composer.is_none());
    assert_eq!(app.account_index, 1);
    assert!(app.detached_send.is_some());
    app.handle_command(Command::Quit);
    assert!(!app.should_quit);
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    assert_eq!(app.account_index, 0);
    assert_eq!(
        app.composer.as_ref().unwrap().body,
        "do not lose this message"
    );
    assert!(app.detached_send.is_none());
}

#[test]
fn confirmed_send_and_raw_export_still_announce_results() {
    let (root, mut app, _rx) = fixture();
    app.pending_send = Some((0, 60_040));
    app.handle_worker_event(event(
        60_040,
        WorkerEventKind::MessageSent {
            smtp_status: "250 OK".into(),
            sent_mailbox: None,
            affected_mailboxes: vec![],
            sent_copy_saved: false,
            sent_copy_warning: None,
            sent_copy_disabled: false,
        },
    ));
    assert!(app.pending_send.is_none());
    assert!(app.refresh_toasts(Instant::now()));
    assert_eq!(app.toast_history_rows()[0].details, "Email sent");

    app.handle_worker_event(event(
        60_041,
        WorkerEventKind::MessageExported {
            path: root.path().join("message.eml"),
        },
    ));
    assert!(app.refresh_toasts(Instant::now()));
    let rows = app.toast_history_rows();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].details.contains("raw message exported"));
}

#[test]
fn unsolicited_or_late_notification_preview_is_ignored() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.new_mail_notifications_enabled = true;
    let stale = || WorkerEventKind::NewMailPreview {
        count: 1,
        id: Some(MessageId("old".into())),
        sender: "Old sender".into(),
        subject: "Old subject".into(),
        excerpt: "Old body".into(),
    };
    app.handle_worker_event(event(60_010, stale()));
    assert!(app.take_new_mail_notice().is_none());
    app.handle_command(Command::ToggleNotifications);
    app.handle_command(Command::ToggleNotifications);
    app.handle_worker_event(event(60_010, stale()));
    assert!(app.take_new_mail_notice().is_none());
    app.accounts[0].mark_disconnected();
    app.handle_worker_event(event(60_010, stale()));
    assert!(app.take_new_mail_notice().is_none());
}

#[test]
fn failed_cached_status_leaves_last_known_counts_visible() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].status_requests.start(
        503,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Reconcile,
        },
    );
    app.handle_worker_event(error(503, "background mailbox count: timeout"));
    assert_eq!(app.accounts[0].mailboxes, vec![inbox()]);
    assert!(!app.accounts[0].status_requests.busy());
}

#[test]
fn list_transport_failure_always_clears_footer_spinner() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 10);
    assert!(app.syncing_with_server());
    app.handle_worker_event(error(10, "broken pipe"));
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].capabilities.is_none());
    assert!(app.accounts[0].mailbox_list_request_id.is_none());
}

#[test]
fn list_permission_error_finishes_spinner_but_keeps_connection() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 11);
    app.handle_worker_event(error(11, "permission denied"));
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].capabilities.is_some());
}

#[test]
fn unrelated_failure_cannot_cancel_matching_list_request() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 12);
    app.handle_worker_event(error(999, "message not found"));
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(12));
    assert!(app.syncing_with_server());
}

#[test]
fn stale_list_failure_cannot_clear_newer_list_request() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 22);
    app.handle_worker_event(error(21, "permission denied"));
    assert!(app.accounts[0].mailboxes_loading);
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(22));
}

#[test]
fn stale_list_result_does_not_replace_folder_names() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 23);
    app.handle_worker_event(event(22, WorkerEventKind::Mailboxes(vec![])));
    assert_eq!(app.accounts[0].mailboxes.len(), 1);
    assert_eq!(app.accounts[0].mailboxes[0].name, "INBOX");
    assert!(app.accounts[0].mailboxes_loading);
}

#[test]
fn matching_empty_list_result_ends_sync() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 24);
    app.handle_worker_event(event(24, WorkerEventKind::Mailboxes(vec![])));
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].mailbox_list_request_id.is_none());
    assert!(app.accounts[0].mailboxes.is_empty());
}

#[test]
fn stale_connected_result_does_not_override_pending_connect() {
    let (_root, mut app, _rx) = fixture();
    app.accounts[0].connecting = true;
    app.accounts[0].connect_request_id = Some(30);
    app.handle_worker_event(event(
        29,
        WorkerEventKind::Connected {
            capabilities: Capabilities::MAILDIR,
        },
    ));
    assert!(app.accounts[0].connecting);
    assert!(app.accounts[0].capabilities.is_none());
    assert!(app.accounts[0].mailbox_list_request_id.is_none());
}

#[test]
fn matching_connect_result_schedules_correlated_list() {
    let (_root, mut app, _rx) = fixture();
    app.accounts[0].connecting = true;
    app.accounts[0].connect_request_id = Some(31);
    app.handle_worker_event(event(
        31,
        WorkerEventKind::Connected {
            capabilities: Capabilities::MAILDIR,
        },
    ));
    assert!(!app.accounts[0].connecting);
    assert!(app.accounts[0].capabilities.is_some());
    assert!(app.accounts[0].mailboxes_loading);
    assert!(app.accounts[0].mailbox_list_request_id.is_some());
}

#[test]
fn manually_reconnecting_supersedes_old_list_request() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 32);
    assert!(app.accounts[0].request_connect());
    let connect_id = app.accounts[0].connect_request_id.unwrap();
    assert!(!app.accounts[0].mailboxes_loading);
    assert!(app.accounts[0].mailbox_list_request_id.is_none());
    app.handle_worker_event(event(32, WorkerEventKind::Mailboxes(vec![])));
    assert_eq!(app.accounts[0].mailboxes.len(), 1);
    assert_eq!(app.accounts[0].mailboxes[0].name, "INBOX");
    assert_eq!(app.accounts[0].connect_request_id, Some(connect_id));
}

#[test]
fn transport_error_drops_stale_list_and_page_together() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 40);
    cached_message(&mut app);
    app.accounts[0].page_inflight = Some(("INBOX".into(), 0));
    app.accounts[0].page_request_id = Some(41);
    app.accounts[0].messages_loading = true;
    app.handle_worker_event(error(40, "connection reset by peer"));
    assert!(!app.syncing_with_server());
    assert_eq!(app.accounts[0].messages.len(), 1);
    assert!(app.accounts[0].unverified_mailboxes.contains("INBOX"));
}

#[test]
fn generic_transport_error_retires_orphaned_page_request() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 42);
    app.handle_worker_event(error(500, "network is unreachable"));
    assert!(app.accounts[0].page_request_id.is_none());
    assert!(app.accounts[0].page_inflight.is_none());
    assert!(!app.accounts[0].messages_loading);
    assert!(!app.syncing_with_server());
}

#[test]
fn unrelated_application_error_does_not_cancel_page_request() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 43);
    app.handle_worker_event(error(501, "message rejected by policy"));
    assert_eq!(app.accounts[0].page_request_id, Some(43));
    assert!(app.syncing_with_server());
}

#[test]
fn old_page_result_after_disconnect_cannot_overwrite_cache() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 44);
    cached_message(&mut app);
    app.handle_worker_event(error(502, "connection closed"));
    app.handle_worker_event(event(
        44,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: page(),
            identity: Some(CacheIdentity::Imap(81)),
            uid_next: None,
            elapsed_micros: 1,
        },
    ));
    assert_eq!(app.accounts[0].messages.len(), 1);
    assert!(!app.syncing_with_server());
}

#[test]
fn matching_page_success_finishes_spinner() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 45);
    app.handle_worker_event(event(
        45,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: page(),
            identity: Some(CacheIdentity::Imap(81)),
            uid_next: None,
            elapsed_micros: 5,
        },
    ));
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].page_inflight.is_none());
}

#[test]
fn stale_page_success_keeps_new_page_inflight() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 46);
    app.handle_worker_event(event(
        45,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: page(),
            identity: Some(CacheIdentity::Imap(81)),
            uid_next: None,
            elapsed_micros: 5,
        },
    ));
    assert_eq!(app.accounts[0].page_request_id, Some(46));
    assert!(app.syncing_with_server());
}

#[test]
fn matching_page_failure_finishes_spinner_without_erasing_cache() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 47);
    cached_message(&mut app);
    app.handle_worker_event(event(
        47,
        WorkerEventKind::MailboxOpenFailed {
            name: "INBOX".into(),
            error: "permission denied".into(),
        },
    ));
    assert!(!app.syncing_with_server());
    assert_eq!(app.accounts[0].messages.len(), 1);
    assert!(app.accounts[0].capabilities.is_some());
}

#[test]
fn stale_page_failure_cannot_clear_newer_page() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 48);
    app.handle_worker_event(event(
        47,
        WorkerEventKind::MailboxOpenFailed {
            name: "INBOX".into(),
            error: "broken pipe".into(),
        },
    ));
    assert_eq!(app.accounts[0].page_request_id, Some(48));
    assert!(app.accounts[0].capabilities.is_some());
    assert!(app.syncing_with_server());
}

#[test]
fn page_transport_failure_clears_spinner_and_marks_cache_unverified() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 49);
    cached_message(&mut app);
    app.handle_worker_event(event(
        49,
        WorkerEventKind::MailboxOpenFailed {
            name: "INBOX".into(),
            error: "broken pipe".into(),
        },
    ));
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].capabilities.is_none());
    assert!(app.accounts[0].unverified_mailboxes.contains("INBOX"));
    assert_eq!(app.accounts[0].messages.len(), 1);
}

#[test]
fn priority_body_transport_failure_does_not_kill_foreground_page() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 50);
    app.accounts[0].body_request_id = Some(51);
    app.accounts[0]
        .pending_bodies
        .insert(MessageId("imap-uid:81:9".into()));
    app.handle_worker_event(event(
        51,
        WorkerEventKind::BodyLoadFailed {
            error: "connection reset by peer".into(),
        },
    ));
    assert!(app.accounts[0].capabilities.is_some());
    assert_eq!(app.accounts[0].page_request_id, Some(50));
    assert!(app.accounts[0].pending_bodies.is_empty());
}

#[test]
fn stale_body_failure_cannot_erase_newer_body_request() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 52);
    app.accounts[0].body_request_id = Some(53);
    let id = MessageId("imap-uid:81:9".into());
    app.accounts[0].pending_bodies.insert(id.clone());
    app.handle_worker_event(event(
        52,
        WorkerEventKind::BodyLoadFailed {
            error: "broken pipe".into(),
        },
    ));
    assert_eq!(app.accounts[0].body_request_id, Some(53));
    assert!(app.accounts[0].pending_bodies.contains(&id));
}

#[test]
fn background_status_transport_error_preserves_foreground_page() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 54);
    app.accounts[0].status_requests.start(
        55,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Refresh,
        },
    );
    app.handle_worker_event(error(55, "background mailbox count: broken pipe"));
    assert_eq!(app.accounts[0].page_request_id, Some(54));
    assert!(app.accounts[0].capabilities.is_some());
    assert!(app.syncing_with_server());
    assert!(!app.accounts[0].status_requests.busy());
}

#[test]
fn unrelated_status_error_cannot_cancel_outstanding_list() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 56);
    app.accounts[0].status_requests.start(
        57,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Initial,
        },
    );
    app.handle_worker_event(error(57, "background mailbox count: timeout"));
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(56));
    assert!(app.accounts[0].mailboxes_loading);
    assert!(app.accounts[0].capabilities.is_some());
}

#[test]
fn attachment_transport_failure_preserves_foreground_sync() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 58);
    let id = MessageId("imap-uid:81:9".into());
    app.attachment_pending_request_id = Some(59);
    app.attachment_pending = Some(id);
    app.handle_worker_event(error(59, "connection reset by peer"));
    assert_eq!(app.accounts[0].page_request_id, Some(58));
    assert!(app.accounts[0].capabilities.is_some());
    assert!(app.attachment_pending.is_none());
}

#[test]
fn disconnect_does_not_cancel_inflight_connect_from_other_worker_error() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 60);
    app.accounts[0].connecting = true;
    app.accounts[0].connect_request_id = Some(61);
    app.handle_worker_event(error(62, "network unreachable"));
    assert_eq!(app.accounts[0].connect_request_id, Some(61));
    assert!(app.accounts[0].connecting);
    assert!(app.accounts[0].page_request_id.is_none());
}

#[test]
fn correlated_connect_failure_stops_spinner_and_allows_retry() {
    let (_root, mut app, _rx) = fixture();
    app.accounts[0].connecting = true;
    app.accounts[0].connect_request_id = Some(63);
    app.handle_worker_event(error(63, "connecting to IMAP server: network unreachable"));
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].connect_request_id.is_none());
    app.reconnect_offline_accounts();
    assert!(app.accounts[0].connecting);
}

#[test]
fn worker_stopped_resets_all_read_only_progress_flags() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 64);
    app.accounts[0].connecting = true;
    app.accounts[0].connect_request_id = Some(65);
    app.accounts[0].page_request_id = Some(66);
    app.accounts[0].page_inflight = Some(("INBOX".into(), 0));
    app.accounts[0].messages_loading = true;
    app.handle_worker_event(event(0, WorkerEventKind::Stopped));
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].capabilities.is_none());
    assert!(app.status.text.contains("worker stopped"));
}

#[test]
fn repeated_disconnect_does_not_erase_cached_messages() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    app.accounts[0].mark_disconnected();
    app.accounts[0].mark_disconnected();
    assert_eq!(app.accounts[0].messages[0].id, id);
    assert!(app.accounts[0].unverified_mailboxes.contains("INBOX"));
    assert!(!app.syncing_with_server());
}

#[test]
fn offline_account_never_schedules_unverified_page_fetch() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].mark_disconnected();
    assert!(!app.accounts[0].request_mailbox_page("INBOX".into(), 0));
    assert!(app.accounts[0].page_request_id.is_none());
    assert!(!app.syncing_with_server());
}

#[test]
fn reconnecting_account_never_schedules_page_before_list() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].connecting = true;
    assert!(!app.accounts[0].request_mailbox_page("INBOX".into(), 0));
    assert!(app.accounts[0].page_inflight.is_none());
}

#[test]
fn status_inflight_is_requeued_on_disconnect_and_late_result_ignored() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 67);
    app.accounts[0].status_requests.start(
        68,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Initial,
        },
    );
    app.accounts[0].mark_disconnected();
    assert!(!app.accounts[0].status_requests.busy());
    // An old STATUS completion cannot be treated as a fresh count.
    assert!(app.accounts[0].status_requests.finish(68).is_none());
    app.handle_worker_event(event(
        68,
        WorkerEventKind::MailboxStatus {
            name: "INBOX".into(),
            total: 900,
            unread: 899,
            inbox: None,
        },
    ));
    assert_eq!(app.accounts[0].mailboxes[0].total, 1);
}

#[test]
fn old_status_reply_does_not_finish_new_status() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].status_requests.start(
        70,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Refresh,
        },
    );
    app.handle_worker_event(event(
        69,
        WorkerEventKind::MailboxStatus {
            name: "INBOX".into(),
            total: 20,
            unread: 18,
            inbox: None,
        },
    ));
    assert!(app.accounts[0].status_requests.busy());
    assert_eq!(app.accounts[0].mailboxes[0].total, 1);
}

#[test]
fn disconnected_account_retains_deferred_read_flags() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0]
        .deferred_seen
        .push(crate::cache::DeferredSeen {
            mailbox: "INBOX".into(),
            validity: 81,
            id: MessageId("imap-uid:81:9".into()),
            seen: true,
        });
    app.accounts[0].mark_disconnected();
    assert_eq!(app.accounts[0].deferred_seen.len(), 1);
}

#[test]
fn disconnect_does_not_requeue_uncertain_mailbox_move() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].deferred_mutations.push(DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 81,
        ids: vec![MessageId("imap-uid:81:9".into())],
        kind: DeferredMutationKind::Move {
            destination: "Archive".into(),
        },
        state: DeferredMutationState::NeedsReview,
    });
    app.accounts[0].mark_disconnected();
    assert_eq!(
        app.accounts[0].deferred_mutations[0].state,
        DeferredMutationState::NeedsReview
    );
}

#[test]
fn transport_failure_on_other_account_does_not_cancel_current_spinner() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 72);
    app.handle_worker_event(WorkerEvent {
        account: 99,
        request_id: 73,
        kind: WorkerEventKind::Error("connection reset".into()),
    });
    assert!(app.syncing_with_server());
    assert_eq!(app.accounts[0].page_request_id, Some(72));
}

#[test]
fn footer_stops_spinning_after_failed_mailbox_list() {
    use ratatui::{Terminal, backend::TestBackend};
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 74);
    let cached_id = cached_message(&mut app);
    app.sidebar_visible = false;
    app.handle_worker_event(error(74, "broken pipe"));
    let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let footer = (0..100u16)
        .map(|x| buffer[(x, 11)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(
        !footer.contains("Syncing with server"),
        "stale footer: {footer}"
    );
    // The non-modal toast temporarily covers the right-hand part of the
    // first message row. Verify the cached message is still navigable and
    // the error is displayed before advancing the toast's dismissal deadline.
    assert!(!app.syncing_with_server());
    let account = &app.accounts[0];
    assert!(
        account
            .visible_message_indices()
            .iter()
            .any(|&index| { account.messages[index].id == cached_id })
    );
    assert!(app.visible_toasts().any(|toast| toast.is_error));
    let row = (0..100u16)
        .map(|x| buffer[(x, 1)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(row.contains("Error"), "missing error toast: {row}");

    // Expire without sleeping, just as the runtime's deadline handler does.
    let deadline = app.toast_deadline().expect("error toast deadline");
    assert!(app.refresh_toasts(deadline));
    assert!(!app.has_visible_toasts());
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let row = (0..100u16)
        .map(|x| buffer[(x, 1)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(
        row.contains("Safe offline message"),
        "cached message lost after toast expiration: {row}"
    );
    let footer = (0..100u16)
        .map(|x| buffer[(x, 11)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(
        !footer.contains("Syncing with server"),
        "stale footer after toast expiration: {footer}"
    );
}

#[test]
fn late_error_from_abandoned_list_cannot_disconnect_new_session() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 80);
    assert!(app.accounts[0].request_connect());
    let active = app.accounts[0].connect_request_id.unwrap();
    app.handle_worker_event(event(
        active,
        WorkerEventKind::Connected {
            capabilities: Capabilities::MAILDIR,
        },
    ));
    let current_list = app.accounts[0].mailbox_list_request_id.unwrap();
    app.handle_worker_event(error(80, "broken pipe"));
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(current_list));
    assert!(app.accounts[0].capabilities.is_some());
    assert!(app.syncing_with_server());
}

#[test]
fn late_background_status_error_does_not_disconnect_recovered_session() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 81);
    app.handle_worker_event(error(8000, "background mailbox count: connection reset"));
    assert_eq!(app.accounts[0].page_request_id, Some(81));
    assert!(app.accounts[0].capabilities.is_some());
}

#[test]
fn jmap_refresh_preserves_inflight_discovery_and_page_correlation() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 700);
    app.accounts[0].jmap = true;
    app.refresh();
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(700));
    assert!(!app.accounts[0].connecting);
    app.accounts[0].mailboxes_loading = false;
    app.accounts[0].mailbox_list_request_id = None;
    waiting_for_page(&mut app, 701);
    app.refresh();
    assert_eq!(app.accounts[0].page_request_id, Some(701));
    assert!(!app.accounts[0].connecting);
}

#[test]
fn account_push_bursts_queue_one_followup_without_status_fanout() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].jmap = true;
    app.handle_worker_event(event(710, WorkerEventKind::AccountChanged));
    let request = app.accounts[0].mailbox_list_request_id.unwrap();
    assert!(app.accounts[0].push_list_inflight);
    assert!(!app.accounts[0].pending_account_refresh);
    for id in 711..720 {
        app.handle_worker_event(event(id, WorkerEventKind::AccountChanged));
    }
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(request));
    assert!(app.accounts[0].pending_account_refresh);
    assert!(!app.accounts[0].status_requests.busy());
    app.handle_worker_event(event(request, WorkerEventKind::Mailboxes(vec![inbox()])));
    assert!(!app.accounts[0].push_list_inflight);
    assert!(app.accounts[0].pending_account_refresh);
    let page_request = app.accounts[0].page_request_id.unwrap();
    app.handle_worker_event(event(
        page_request,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: page(),
            identity: Some(CacheIdentity::Imap(81)),
            uid_next: None,
            elapsed_micros: 0,
        },
    ));
    assert!(app.accounts[0].push_list_inflight);
    assert!(!app.accounts[0].pending_account_refresh);
    assert_ne!(app.accounts[0].mailbox_list_request_id, Some(request));
}

#[test]
fn refresh_does_not_queue_multiple_connects_while_one_is_pending() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 82);
    cached_message(&mut app);
    app.refresh();
    let id = app.accounts[0].connect_request_id;
    for _ in 0..25 {
        app.refresh();
        app.reconnect_offline_accounts();
    }
    assert!(id.is_some());
    assert_eq!(app.accounts[0].connect_request_id, id);
    assert_eq!(app.accounts[0].messages.len(), 1);
}

#[test]
fn background_status_and_priority_body_errors_never_cancel_active_connect() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].connecting = true;
    app.accounts[0].connect_request_id = Some(84);
    app.accounts[0].status_requests.start(
        85,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Refresh,
        },
    );
    app.accounts[0].body_request_id = Some(86);
    app.handle_worker_event(error(85, "background mailbox count: timeout"));
    app.handle_worker_event(event(
        86,
        WorkerEventKind::BodyLoadFailed {
            error: "unexpected EOF".into(),
        },
    ));
    assert_eq!(app.accounts[0].connect_request_id, Some(84));
    assert!(app.accounts[0].connecting);
}

#[test]
fn disconnected_account_stays_idle_even_with_pending_background_refresh() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].status_requests.start(
        87,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Refresh,
        },
    );
    app.accounts[0].mark_disconnected();
    assert!(!app.syncing_with_server());
    assert!(!app.accounts[0].status_requests.busy());
}

#[test]
fn reconnect_cycle_can_repeat_without_stranding_progress_indicators() {
    let (_root, mut app, _rx) = fixture();
    for turn in 0..12 {
        assert!(app.accounts[0].request_connect(), "connect {turn}");
        let connect_id = app.accounts[0].connect_request_id.unwrap();
        app.handle_worker_event(event(
            connect_id,
            WorkerEventKind::Connected {
                capabilities: Capabilities::MAILDIR,
            },
        ));
        let list_id = app.accounts[0].mailbox_list_request_id.unwrap();
        app.handle_worker_event(event(list_id, WorkerEventKind::Mailboxes(vec![])));
        assert!(!app.syncing_with_server(), "connected sync #{turn}");
        app.accounts[0].mark_disconnected();
        assert!(!app.syncing_with_server(), "disconnected sync #{turn}");
    }
}

#[test]
fn abandoned_list_tombstones_remain_memory_bounded() {
    let (_root, mut app, _rx) = fixture();
    for id in 1..=500 {
        app.accounts[0].mailbox_list_request_id = Some(id);
        app.accounts[0].mailboxes_loading = true;
        app.accounts[0].abandon_mailbox_list();
    }
    assert_eq!(app.accounts[0].abandoned_list_requests.len(), 64);
    assert!(app.accounts[0].is_abandoned_list_request(500));
    assert!(!app.accounts[0].is_abandoned_list_request(1));
}

#[test]
fn sync_spinner_is_not_activated_by_status_only_or_pending_review() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].status_requests.start(
        90,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Initial,
        },
    );
    app.accounts[0].deferred_mutations.push(DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 81,
        ids: vec![MessageId("imap-uid:81:9".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::NeedsReview,
    });
    assert!(!app.syncing_with_server());
    assert!(
        app.visible_warnings()
            .iter()
            .any(|warning| warning.contains("review"))
    );
}

#[test]
fn stalled_list_request_times_out_without_stranding_spinner() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 100);
    cached_message(&mut app);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(121));
    app.reconnect_offline_accounts();
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].capabilities.is_none());
    assert_eq!(app.accounts[0].messages.len(), 1);
    assert!(app.status.text.contains("sync timed out"));
}

#[test]
fn recent_sync_request_cannot_be_timed_out_by_reconnect_timer() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 101);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(15));
    app.reconnect_offline_accounts();
    assert!(app.syncing_with_server());
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(101));
}

#[test]
fn stalled_page_request_times_out_but_preserves_cached_rows() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 102);
    let id = cached_message(&mut app);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(121));
    app.reconnect_offline_accounts();
    assert!(!app.syncing_with_server());
    assert_eq!(app.accounts[0].messages[0].id, id);
    assert!(app.accounts[0].unverified_mailboxes.contains("INBOX"));
}

#[test]
fn stalled_connect_request_releases_lock_and_can_retry() {
    let (_root, mut app, _rx) = fixture();
    // Use an actual queued request ID: the process-wide counter may equal any
    // hard-coded ID when tests run concurrently.
    assert!(app.accounts[0].request_connect());
    let stalled_id = app.accounts[0].connect_request_id.unwrap();
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(121));
    app.reconnect_offline_accounts();
    assert!(!app.accounts[0].connecting);
    assert!(!app.syncing_with_server());
    assert!(app.accounts[0].connect_request_id.is_none());
    app.reconnect_offline_accounts();
    assert!(app.accounts[0].connecting);
    assert_ne!(app.accounts[0].connect_request_id, Some(stalled_id));
}

#[test]
fn late_list_response_after_timeout_cannot_resurrect_old_session() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 104);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(121));
    app.reconnect_offline_accounts();
    app.handle_worker_event(event(104, WorkerEventKind::Mailboxes(vec![])));
    assert!(app.accounts[0].capabilities.is_none());
    assert_eq!(app.accounts[0].mailboxes.len(), 1);
    assert!(!app.syncing_with_server());
}

#[test]
fn timeout_preserves_uncertain_write_state_for_manual_review() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    let (_root, mut app, _rx) = fixture();
    waiting_for_list(&mut app, 105);
    app.accounts[0].deferred_mutations.push(DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 81,
        ids: vec![MessageId("imap-uid:81:9".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::NeedsReview,
    });
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(121));
    app.reconnect_offline_accounts();
    assert_eq!(
        app.accounts[0].deferred_mutations[0].state,
        DeferredMutationState::NeedsReview
    );
    assert!(
        app.visible_warnings()
            .iter()
            .any(|warning| warning.contains("manual review"))
    );
}

#[test]
fn unrelated_worker_error_must_not_cancel_pending_reply_fetch() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    app.pending_compose = Some(PendingCompose {
        account: 0,
        request_id: 110,
        message_id: id,
        intent: ComposeIntent::Reply {
            quote: true,
            audience: ReplyAudience::Sender,
        },
        mailbox: "INBOX".into(),
        summary: app.accounts[0].messages[0].clone(),
        cache_identity: Some(CacheIdentity::Imap(81)),
        cache_only: false,
        initial_body: "\n\n".into(),
    });
    app.handle_worker_event(error(111, "unrelated mailbox permission denied"));
    assert!(app.pending_compose.is_some());
    assert_eq!(app.pending_compose.as_ref().unwrap().request_id, 110);
}

#[test]
fn matching_worker_error_may_cancel_pending_reply_fetch() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    app.pending_compose = Some(PendingCompose {
        account: 0,
        request_id: 112,
        message_id: id,
        intent: ComposeIntent::Forward,
        mailbox: "INBOX".into(),
        summary: app.accounts[0].messages[0].clone(),
        cache_identity: Some(CacheIdentity::Imap(81)),
        cache_only: false,
        initial_body: "\n\n".into(),
    });
    app.handle_worker_event(error(112, "could not download original MIME"));
    assert!(app.pending_compose.is_none());
}

#[test]
fn old_raw_reply_completion_cannot_replace_newer_compose_request() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    app.pending_compose = Some(PendingCompose {
        account: 0,
        request_id: 114,
        message_id: id.clone(),
        intent: ComposeIntent::Forward,
        mailbox: "INBOX".into(),
        summary: app.accounts[0].messages[0].clone(),
        cache_identity: Some(CacheIdentity::Imap(81)),
        cache_only: false,
        initial_body: "\n\n".into(),
    });
    app.handle_worker_event(event(
        113,
        WorkerEventKind::DraftPrepared {
            id,
            result: Ok(Box::new(Composer::new())),
        },
    ));
    assert!(app.pending_compose.is_some());
    assert!(app.composer.is_none());
}

#[test]
fn draft_preview_completion_is_correlated_and_errors_do_not_leave_a_stuck_prompt() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = MessageId("imap-uid:81:9".into());
    app.pending_draft = Some(PendingDraft {
        account: 0,
        request_id: 201,
        mailbox: "Drafts".into(),
        message_id: id.clone(),
        composer: None,
    });
    app.handle_worker_event(event(
        200,
        WorkerEventKind::DraftPrepared {
            id: id.clone(),
            result: Ok(Box::new(Composer::new())),
        },
    ));
    assert!(app.pending_draft.as_ref().unwrap().composer.is_none());

    app.handle_worker_event(event(
        201,
        WorkerEventKind::DraftPrepared {
            id: id.clone(),
            result: Err("malformed MIME".into()),
        },
    ));
    assert!(app.pending_draft.is_none());
    assert!(app.status.text.contains("malformed MIME"));

    app.pending_draft = Some(PendingDraft {
        account: 0,
        request_id: 203,
        mailbox: "Drafts".into(),
        message_id: id.clone(),
        composer: None,
    });
    app.handle_worker_event(event(
        203,
        WorkerEventKind::DraftPrepared {
            id,
            result: Ok(Box::new(Composer::new())),
        },
    ));
    assert!(app.pending_draft.as_ref().unwrap().composer.is_some());
}

#[test]
fn retired_foreground_events_cannot_disconnect_a_recovered_account() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    account.foreground_generation = 1;
    account.connecting = true;
    account.connect_request_id = Some(77);
    account.mailboxes_loading = false;
    let old_folders = account.mailboxes.clone();
    app.handle_foreground_worker_event(0, error(10, "connection reset by peer"));
    app.handle_foreground_worker_event(0, event(11, WorkerEventKind::Mailboxes(vec![])));
    app.handle_foreground_worker_event(
        0,
        event(
            12,
            WorkerEventKind::Connected {
                capabilities: Capabilities::MAILDIR,
            },
        ),
    );
    assert_eq!(app.accounts[0].mailboxes.len(), old_folders.len());
    assert!(app.accounts[0].capabilities.is_some());
    assert!(app.accounts[0].connecting);
    assert_eq!(app.accounts[0].connect_request_id, Some(77));
    app.handle_foreground_worker_event(
        1,
        event(
            77,
            WorkerEventKind::Connected {
                capabilities: Capabilities::MAILDIR,
            },
        ),
    );
    assert!(!app.accounts[0].connecting);
    assert!(app.accounts[0].mailboxes_loading);
}

#[test]
fn stale_refresh_recovers_without_waiting_for_old_mailbox_list() {
    let (root, mut app, rx) = fixture();
    let (tx, rx2) = std::sync::mpsc::sync_channel(32);
    let config = Config::single_maildir("Local".into(), root.path().into());
    // The original foreground worker may be blocked in a transport read.
    // Recovery uses a new independently connected worker.
    app.accounts[0]
        .worker
        .enable_foreground_recovery(0, config.accounts[0].clone(), tx);
    online(&mut app);
    let cached = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.mailboxes_loading = true;
    account.mailbox_list_request_id = Some(99);
    account.sync_progress_at = Some(Instant::now() - Duration::from_secs(16));
    assert!(app.syncing_with_server());
    app.recover_stalled_foreground_accounts();
    assert_eq!(app.accounts[0].foreground_generation, 1);
    assert!(app.accounts[0].connecting);
    assert_eq!(app.accounts[0].messages[0].id, cached);
    let RuntimeEvent::ForegroundWorker { generation, event } = rx2
        .recv_timeout(Duration::from_secs(1))
        .expect("new worker should connect")
    else {
        panic!("expected new foreground connect event")
    };
    assert_eq!(generation, 1);
    assert!(matches!(event.kind, WorkerEventKind::Connected { .. }));
    app.handle_foreground_worker_event(generation, event);
    assert!(app.accounts[0].mailboxes_loading);
    // The original account's worker is still alive; its events are from the
    // old generation and cannot overwrite the new session.
    app.handle_foreground_worker_event(0, error(99, "broken pipe"));
    assert!(app.accounts[0].mailboxes_loading);
    drop(rx);
}

#[test]
fn healthy_short_refresh_does_not_rotate_workers() {
    let (root, mut app, _rx) = fixture();
    let (tx, _events) = std::sync::mpsc::sync_channel(32);
    let config = Config::single_maildir("Local".into(), root.path().into());
    app.accounts[0]
        .worker
        .enable_foreground_recovery(0, config.accounts[0].clone(), tx);
    waiting_for_list(&mut app, 100);
    app.accounts[0].sync_progress_at = Some(Instant::now());
    app.recover_stalled_foreground_accounts();
    assert_eq!(app.accounts[0].foreground_generation, 0);
    assert_eq!(app.accounts[0].mailbox_list_request_id, Some(100));
    assert!(app.syncing_with_server());
}

#[test]
fn unsafe_pending_send_never_retires_a_foreground_worker() {
    let (root, mut app, _rx) = fixture();
    let (tx, _events) = std::sync::mpsc::sync_channel(32);
    let config = Config::single_maildir("Local".into(), root.path().into());
    app.accounts[0]
        .worker
        .enable_foreground_recovery(0, config.accounts[0].clone(), tx);
    waiting_for_list(&mut app, 101);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(16));
    app.pending_send = Some((0, 102));
    app.recover_stalled_foreground_accounts();
    assert_eq!(app.accounts[0].foreground_generation, 0);
    assert!(app.accounts[0].mailboxes_loading);
    assert_eq!(app.pending_send, Some((0, 102)));
}

#[test]
fn queued_mutation_prevents_abandoning_a_possible_server_write() {
    let (root, mut app, _rx) = fixture();
    let (tx, _events) = std::sync::mpsc::sync_channel(32);
    let config = Config::single_maildir("Local".into(), root.path().into());
    app.accounts[0]
        .worker
        .enable_foreground_recovery(0, config.accounts[0].clone(), tx);
    waiting_for_list(&mut app, 103);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(16));
    app.accounts[0]
        .pending_mutation_labels
        .insert(104, "pending move");
    app.recover_stalled_foreground_accounts();
    assert_eq!(app.accounts[0].foreground_generation, 0);
    assert!(app.accounts[0].mailboxes_loading);
    assert!(app.accounts[0].pending_mutation_labels.contains_key(&104));
}

#[test]
fn stalled_account_recovery_does_not_change_another_healthy_account() {
    let root = tempfile::tempdir().unwrap();
    for name in ["cur", "new", "tmp"] {
        std::fs::create_dir(root.path().join(name)).unwrap();
    }
    let mut config = Config::single_maildir("University".into(), root.path().into());
    let mut gmail = config.accounts[0].clone();
    gmail.name = "Gmail".into();
    config.accounts.push(gmail);
    let (tx, _rx) = std::sync::mpsc::sync_channel(32);
    let mut workers = Vec::new();
    for (index, account) in config.accounts.iter().enumerate() {
        let mut worker = WorkerHandle::spawn(
            index,
            Box::new(crate::backend::MaildirBackend::new(root.path().into())),
            None,
            None,
            tx.clone(),
        );
        worker.enable_foreground_recovery(index, account.clone(), tx.clone());
        workers.push(worker);
    }
    let mut app = App::new(&config, workers);
    app.accounts[0].capabilities = Some(Capabilities::MAILDIR);
    app.accounts[0].mailboxes_loading = true;
    app.accounts[0].mailbox_list_request_id = Some(105);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(16));
    app.accounts[1].capabilities = Some(Capabilities::MAILDIR);
    app.recover_stalled_foreground_accounts();
    assert_eq!(app.accounts[0].foreground_generation, 1);
    assert_eq!(app.accounts[1].foreground_generation, 0);
    assert!(app.accounts[1].capabilities.is_some());
    assert!(!app.accounts[1].syncing_with_server());
}

#[test]
fn retired_page_result_cannot_replace_cached_mail_or_clear_new_sync() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let cached = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.foreground_generation = 2;
    account.messages_loading = true;
    account.page_request_id = Some(201);
    account.page_inflight = Some(("INBOX".into(), 0));
    app.handle_foreground_worker_event(
        1,
        event(
            200,
            WorkerEventKind::MailboxOpened {
                name: "INBOX".into(),
                page: page(),
                identity: Some(CacheIdentity::Imap(81)),
                uid_next: Some(100),
                elapsed_micros: 1,
            },
        ),
    );
    assert!(app.accounts[0].messages_loading);
    assert_eq!(app.accounts[0].page_request_id, Some(201));
    assert_eq!(app.accounts[0].messages[0].id, cached);
    app.handle_foreground_worker_event(
        1,
        event(
            200,
            WorkerEventKind::MailboxOpenFailed {
                name: "INBOX".into(),
                error: "connection reset".into(),
            },
        ),
    );
    assert!(app.accounts[0].capabilities.is_some());
    assert!(app.accounts[0].messages_loading);
}

#[test]
fn recovered_maildir_connect_list_and_select_finish_footer_sync() {
    let (root, mut app, _rx) = fixture();
    let (tx, events) = std::sync::mpsc::sync_channel(64);
    let config = Config::single_maildir("Local".into(), root.path().into());
    app.accounts[0]
        .worker
        .enable_foreground_recovery(0, config.accounts[0].clone(), tx);
    waiting_for_list(&mut app, 301);
    app.accounts[0].sync_progress_at = Some(Instant::now() - Duration::from_secs(16));
    app.recover_stalled_foreground_accounts();
    assert!(app.accounts[0].connecting);
    let mut connected = false;
    let mut listed = false;
    let mut opened = false;
    for _ in 0..16 {
        let RuntimeEvent::ForegroundWorker { generation, event } = events
            .recv_timeout(Duration::from_secs(2))
            .expect("recovery must progress")
        else {
            panic!("unexpected non-foreground event")
        };
        assert_eq!(generation, 1);
        match &event.kind {
            WorkerEventKind::Connected { .. } => connected = true,
            WorkerEventKind::Mailboxes(_) => listed = true,
            WorkerEventKind::MailboxOpened { .. } => opened = true,
            _ => {}
        }
        app.handle_foreground_worker_event(generation, event);
        if connected && listed && opened {
            break;
        }
    }
    assert!(
        connected && listed && opened,
        "replacement must progress through LIST/SELECT"
    );
    assert!(!app.accounts[0].syncing_with_server());
}

#[test]
fn connection_notice_clears_on_confirmed_list_not_just_connect() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].mark_disconnected();
    assert!(
        app.all_warnings()
            .iter()
            .any(|w| w.contains("connection unavailable"))
    );
    let incident = app.accounts[0].offline_incident_number;

    // A stale connect response must not clear the notice.
    app.accounts[0].connect_request_id = Some(101);
    app.handle_worker_event(event(
        100,
        WorkerEventKind::Connected {
            capabilities: Capabilities::MAILDIR,
        },
    ));
    assert!(app.accounts[0].offline_incident_active);

    app.handle_worker_event(event(
        101,
        WorkerEventKind::Connected {
            capabilities: Capabilities::MAILDIR,
        },
    ));
    assert!(
        app.accounts[0].offline_incident_active,
        "successful connect is not yet a completed mailbox synchronization"
    );
    let list_id = app.accounts[0].mailbox_list_request_id.unwrap();
    app.handle_worker_event(event(list_id, WorkerEventKind::Mailboxes(vec![inbox()])));
    assert!(!app.accounts[0].offline_incident_active);
    assert!(
        !app.all_warnings()
            .iter()
            .any(|w| w.contains("connection unavailable"))
    );

    // A later outage has a new identity; don't suppress it as previously fixed.
    app.accounts[0].mark_disconnected();
    assert_eq!(app.accounts[0].offline_incident_number, incident + 1);
    assert!(
        app.all_warnings()
            .iter()
            .any(|w| w.contains("connection unavailable"))
    );
}

#[test]
fn successful_correlated_page_clears_stale_connection_notice() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].mark_disconnected();
    assert!(app.accounts[0].offline_incident_active);
    // Simulate a connection restored before a manual page refresh.
    app.accounts[0].capabilities = Some(Capabilities::MAILDIR);
    app.accounts[0].current_mailbox = Some("INBOX".into());
    app.accounts[0].page_request_id = Some(200);
    app.accounts[0].page_inflight = Some(("INBOX".into(), 0));

    // Late superseded pages must not clear an active incident.
    app.handle_worker_event(event(
        199,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: page(),
            identity: None,
            uid_next: None,
            elapsed_micros: 100,
        },
    ));
    assert!(app.accounts[0].offline_incident_active);

    app.handle_worker_event(event(
        200,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: page(),
            identity: None,
            uid_next: None,
            elapsed_micros: 100,
        },
    ));
    assert!(!app.accounts[0].offline_incident_active);
    assert!(
        !app.all_warnings()
            .iter()
            .any(|w| w.contains("connection unavailable"))
    );
}

#[test]
fn failed_reconnect_does_not_clear_connection_notice() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].mark_disconnected();
    app.accounts[0].connect_request_id = Some(301);
    app.accounts[0].connecting = true;
    app.handle_worker_event(error(301, "OAuth token request failed (network/TLS error)"));
    assert!(app.accounts[0].offline_incident_active);
    assert!(app.accounts[0].capabilities.is_none());
    assert!(
        app.all_warnings()
            .iter()
            .any(|w| w.contains("connection unavailable"))
    );
}

#[test]
fn native_query_results_do_not_replace_canonical_cache() {
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 800);
    let original = cached_message(&mut app);
    let account = &mut app.accounts[0];
    let identity = CacheIdentity::Jmap {
        account_id: "a".into(),
        mailbox_id: "m".into(),
        email_state: Some("s".into()),
        query_state: None,
    };
    account
        .cache_identities
        .insert("INBOX".into(), identity.clone());
    account.save_current_cache();
    account.native_view = Some(crate::backend::MailboxView::Search("test".into()));
    let result = crate::mail::parse_summary(
        MessageId("result".into()),
        b"Subject: Result\r\n\r\n",
        19,
        MessageFlags::empty(),
    )
    .unwrap();
    app.handle_worker_event(event(
        800,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: MessagePage {
                messages: vec![result],
                offset: 0,
                next_offset: 1,
                has_more: false,
            },
            identity: Some(identity.clone()),
            uid_next: None,
            elapsed_micros: 5,
        },
    ));
    let account = &app.accounts[0];
    assert_eq!(account.messages[0].id.0, "result");
    assert!(account.current_cache_snapshot().is_none());
    assert_eq!(account.mailbox_cache["INBOX"].messages[0].id, original);
    assert_eq!(account.cache_identities["INBOX"], identity);
}

#[test]
fn offline_conversation_projection_does_not_modify_canonical_cache() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    for (uid, raw) in [
        (
            10,
            "Subject: Reply\r\nMessage-ID: <b@example.org>\r\nReferences: <a@example.org>\r\n\r\n",
        ),
        (
            9,
            "Subject: Original\r\nMessage-ID: <a@example.org>\r\n\r\n",
        ),
        (
            8,
            "Subject: Unrelated\r\nMessage-ID: <c@example.org>\r\n\r\n",
        ),
    ] {
        let mut message = crate::mail::parse_summary(
            MessageId(format!("imap-uid:81:{uid}")),
            raw.as_bytes(),
            0,
            MessageFlags::empty(),
        )
        .unwrap();
        message.timestamp = uid;
        account.messages.push(message);
    }
    account.next_page_offset = 3;
    account.has_more = true;
    account.mark_disconnected();
    assert!(app.accounts[0].threading_enabled);
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 2]);
    assert!(app.accounts[0].local_thread_view.is_none());
    assert_eq!(
        app.accounts[0].inline_thread_rows(),
        vec![
            (0, crate::threading::ThreadRow::Collapsed(2)),
            (2, crate::threading::ThreadRow::Plain)
        ]
    );
    assert_eq!(
        app.accounts[0]
            .current_cache_snapshot()
            .unwrap()
            .messages
            .len(),
        3
    );
    app.open_native_thread();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 1, 2]);
    assert!(app.accounts[0].native_view.is_none());
    assert!(!app.accounts[0].request_next_page());
    app.collapse_selected_thread();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 2]);
    app.begin_search();
    app.accounts[0].search_query = "Original".into();
    app.accounts[0].normalize_search_selection();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![1]);
    app.accounts[0].search_query.clear();
    app.accounts[0].search_editing = false;
    app.accounts[0].normalize_search_selection();
    assert_eq!(app.accounts[0].message_index, 0);
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 2]);
    app.toggle_native_threads();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 1, 2]);
    assert!(!app.accounts[0].threading_enabled);
    assert_eq!(app.accounts[0].next_page_offset, 3);
    app.toggle_native_threads();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 2]);
    assert!(app.accounts[0].threading_enabled);
}

#[test]
fn native_memberships_enrich_only_correlated_canonical_rows_and_survive_disconnect() {
    use crate::threading::LocalThreadView;
    let (_root, mut app, _rx) = fixture();
    waiting_for_page(&mut app, 850);
    let original = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.save_current_cache();
    account.native_view = Some(crate::backend::MailboxView::Threads);
    account.local_thread_view = Some(LocalThreadView::Collapsed);
    let identity = CacheIdentity::Imap(81);
    let result = account.messages[0].clone();
    let queried = |id| {
        event(
            id,
            WorkerEventKind::MailboxQueried {
                name: "INBOX".into(),
                page: MessagePage {
                    messages: vec![result.clone()],
                    offset: 0,
                    next_offset: 1,
                    has_more: false,
                },
                identity: Some(identity.clone()),
                memberships: HashMap::from([
                    (original.clone(), "gmail:123".into()),
                    (MessageId("imap-uid:81:99".into()), "gmail:123".into()),
                ]),
                elapsed_micros: 5,
            },
        )
    };
    app.handle_worker_event(queried(849));
    assert!(
        app.accounts[0].mailbox_cache["INBOX"].messages[0]
            .thread_id
            .is_none()
    );
    app.handle_worker_event(queried(850));
    assert_eq!(app.accounts[0].mailbox_cache["INBOX"].messages.len(), 1);
    assert_eq!(
        app.accounts[0].mailbox_cache["INBOX"].messages[0]
            .thread_id
            .as_deref(),
        Some("gmail:123")
    );
    app.accounts[0].mark_disconnected();
    assert_eq!(
        app.accounts[0].local_thread_view,
        Some(LocalThreadView::Collapsed)
    );
    assert_eq!(app.accounts[0].messages[0].id, original);
    assert_eq!(
        app.accounts[0].messages[0].thread_id.as_deref(),
        Some("gmail:123")
    );
}

#[test]
fn browser_thread_shortcuts_work_with_split_preview_and_reader_bindings_are_preserved() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.messages[0].thread_id = Some("same".into());
    let mut reply = account.messages[0].clone();
    reply.id = MessageId("imap-uid:81:10".into());
    account.messages.push(reply);
    app.accounts[0].mark_disconnected();
    app.preview_split = true;
    app.focus = Focus::Messages;
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    app.handle_key(key('t'));
    assert!(!app.accounts[0].threading_enabled);
    app.handle_key(key('t'));
    assert!(app.accounts[0].threading_enabled);
    app.handle_key(key('o'));
    assert!(app.accounts[0].selected_inline_expanded());
    assert_eq!(app.accounts[0].selected_message().unwrap().id, id);
    app.message_open = true;
    app.focus = Focus::Preview;
    app.handle_key(key('t'));
    assert!(app.accounts[0].threading_enabled);
    assert!(app.status.text.contains("rich and plain"));
    app.handle_key(key('o'));
    assert!(app.accounts[0].selected_inline_expanded());
    assert!(app.message_open);
    assert!(app.status.text.contains("not on a link"));
}

fn inline_message(uid: i64, subject: &str, native: Option<&str>) -> MessageSummary {
    let raw = format!("Subject: {subject}\r\n\r\nbody");
    let mut message = crate::mail::parse_summary(
        MessageId(format!("imap-uid:81:{uid}")),
        raw.as_bytes(),
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    message.timestamp = uid;
    message.thread_id = native.map(str::to_owned);
    message
}

#[test]
fn independent_inline_expansions_and_child_collapse_keep_other_rows() {
    use crate::threading::ThreadRow::*;
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    account.messages = vec![
        inline_message(10, "A reply", Some("a")),
        inline_message(9, "B reply", Some("b")),
        inline_message(8, "A root", Some("a")),
        inline_message(7, "Other", None),
        inline_message(6, "B root", Some("b")),
    ];
    account.mark_disconnected();
    assert_eq!(
        app.accounts[0].inline_thread_rows(),
        vec![(0, Collapsed(2)), (1, Collapsed(2)), (3, Plain)]
    );
    app.open_native_thread();
    app.accounts[0].message_index = 1;
    app.open_native_thread();
    assert_eq!(
        app.accounts[0].inline_thread_rows(),
        vec![
            (0, Expanded(2)),
            (2, Child { last: true }),
            (1, Expanded(2)),
            (4, Child { last: true }),
            (3, Plain)
        ]
    );
    app.accounts[0].message_index = 2;
    app.collapse_selected_thread();
    assert_eq!(app.accounts[0].message_index, 0);
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 1, 4, 3]);
    app.toggle_native_threads();
    assert!(app.accounts[0].inline_thread_rows().is_empty());
    assert_eq!(
        app.accounts[0].visible_message_indices(),
        vec![0, 1, 2, 3, 4]
    );
}

#[test]
fn browser_upper_o_expands_all_known_threads_then_collapses_them() {
    use crate::threading::ThreadRow::*;
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    account.messages = vec![
        inline_message(10, "A reply", Some("a")),
        inline_message(9, "B reply", Some("b")),
        inline_message(8, "A root", Some("a")),
        inline_message(7, "Other", None),
        inline_message(6, "B root", Some("b")),
    ];
    app.focus = Focus::Messages;
    let key = |modifiers| KeyEvent::new(KeyCode::Char('O'), modifiers);
    // Start from a mixed state and ensure expanding all performs no discovery.
    app.accounts[0]
        .expanded_threads
        .insert(MessageId("imap-uid:81:10".into()));
    app.handle_key(key(KeyModifiers::SHIFT));
    assert_eq!(
        app.accounts[0].inline_thread_rows(),
        vec![
            (0, Expanded(2)),
            (2, Child { last: true }),
            (1, Expanded(2)),
            (4, Child { last: true }),
            (3, Plain),
        ]
    );
    assert!(app.accounts[0].inline_thread_requests.is_empty());
    app.accounts[0].message_index = 4;
    app.preview_split = true;
    app.handle_key(key(KeyModifiers::NONE));
    assert_eq!(
        app.accounts[0].inline_thread_rows(),
        vec![(0, Collapsed(2)), (1, Collapsed(2)), (3, Plain)]
    );
    assert_eq!(app.accounts[0].message_index, 1);
    assert!(app.accounts[0].threading_enabled);
    app.message_open = true;
    app.focus = Focus::Preview;
    // In the full reader O still opens original HTML, not threads.
    app.handle_key(key(KeyModifiers::SHIFT));
    assert!(app.status.text.contains("HTML original"));
    assert!(app.accounts[0].expanded_threads.is_empty());
    app.message_open = false;
    app.focus = Focus::Messages;
    app.toggle_native_threads();
    app.handle_key(key(KeyModifiers::SHIFT));
    assert!(!app.accounts[0].threading_enabled);
    assert!(app.accounts[0].expanded_threads.is_empty());
}

#[test]
fn browser_upper_o_cancels_pending_single_thread_discovery() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let _ = cached_message(&mut app);
    app.focus = Focus::Messages;
    app.open_native_thread();
    assert!(!app.accounts[0].inline_thread_requests.is_empty());
    app.handle_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
    assert!(app.accounts[0].inline_thread_requests.is_empty());
    assert!(app.accounts[0].expanded_threads.is_empty());
}

#[test]
fn native_discovery_preserves_cached_rows_bodies_and_regular_pagination() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    account.messages = vec![
        inline_message(10, "Reply", Some("a")),
        inline_message(9, "Other", None),
        inline_message(8, "Root", Some("a")),
    ];
    let seed = account.messages[0].id.clone();
    let reply = account.messages[2].id.clone();
    account.bodies.insert(
        reply.clone(),
        crate::mail::parse_body(reply.clone(), b"Subject: Root\r\n\r\nbody").unwrap(),
    );
    account.next_page_offset = 3;
    account.has_more = true;
    app.open_native_thread();
    let account = &app.accounts[0];
    let request = *account
        .inline_thread_requests
        .keys()
        .next()
        .expect("thread query in flight");
    assert_eq!(account.visible_message_indices(), vec![0, 2, 1]);
    assert!(account.page_request_id.is_none());
    assert!(account.bodies.contains_key(&reply));
    let older = inline_message(7, "Older reply", Some("a"));
    let older_id = older.id.clone();
    app.accounts[0].message_index = 2;
    app.message_open = true;
    app.handle_worker_event(event(
        request,
        WorkerEventKind::ThreadDiscovered {
            name: "INBOX".into(),
            page: MessagePage {
                messages: vec![older],
                offset: 0,
                next_offset: 1,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(81)),
            memberships: HashMap::from([(seed, "a".into())]),
        },
    ));
    let account = &app.accounts[0];
    assert_eq!(account.visible_message_indices(), vec![0, 2, 3, 1]);
    assert_eq!(account.selected_message().unwrap().id, reply);
    assert!(account.selected_body().is_some());
    assert_eq!(account.next_page_offset, 3);
    assert!(account.has_more);
    assert!(account.inline_thread_extra.contains(&older_id));
    assert_eq!(account.current_cache_snapshot().unwrap().messages.len(), 3);
    app.accounts[0].mark_disconnected();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 2, 3, 1]);
}

#[test]
fn collapsing_pending_conversation_ignores_late_native_result() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let original = cached_message(&mut app);
    app.open_native_thread();
    let request = *app.accounts[0]
        .inline_thread_requests
        .keys()
        .next()
        .unwrap();
    app.open_native_thread();
    assert!(app.accounts[0].inline_thread_requests.is_empty());
    app.handle_worker_event(event(
        request,
        WorkerEventKind::ThreadDiscovered {
            name: "INBOX".into(),
            page: MessagePage {
                messages: vec![inline_message(7, "Older", Some("a"))],
                offset: 0,
                next_offset: 1,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(81)),
            memberships: HashMap::from([(original.clone(), "a".into())]),
        },
    ));
    assert!(app.accounts[0].native_view.is_none());
    assert_eq!(app.accounts[0].messages.len(), 1);
    assert_eq!(app.accounts[0].messages[0].id, original);
    assert!(app.accounts[0].messages[0].thread_id.is_none());
}

#[test]
fn expansion_survives_new_representative_and_local_search() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    account.messages = vec![
        inline_message(10, "Reply", Some("a")),
        inline_message(9, "Other", None),
        inline_message(8, "Root", Some("a")),
    ];
    account.mark_disconnected();
    app.open_native_thread();
    app.accounts[0]
        .messages
        .insert(0, inline_message(11, "New reply", Some("a")));
    let account = &mut app.accounts[0];
    account.message_index = 1;
    assert_eq!(account.visible_message_indices(), vec![0, 1, 3, 2]);
    app.begin_search();
    app.accounts[0].search_query = "Root".into();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![3]);
    assert!(app.accounts[0].inline_thread_rows().is_empty());
    app.accounts[0].search_query.clear();
    app.accounts[0].search_editing = false;
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 1, 3, 2]);
}

#[test]
fn supplemental_thread_reply_is_promoted_by_normal_page_without_duplication() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    account.messages = vec![
        inline_message(10, "Reply", Some("gmail:2")),
        inline_message(9, "Other", None),
    ];
    let seed = account.messages[0].id.clone();
    let older = inline_message(8, "Root", Some("gmail:2"));
    let older_id = older.id.clone();
    account.messages.push(older);
    account.inline_thread_extra.insert(older_id.clone());
    account.expanded_threads.insert(seed);
    account.next_page_offset = 2;
    account.has_more = true;
    account.page_request_id = Some(982);
    account.page_inflight = Some(("INBOX".into(), 2));
    app.handle_worker_event(event(
        982,
        WorkerEventKind::MailboxOpened {
            name: "INBOX".into(),
            page: MessagePage {
                messages: vec![inline_message(8, "Root", None)],
                offset: 2,
                next_offset: 3,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(81)),
            uid_next: None,
            elapsed_micros: 5,
        },
    ));
    let account = &app.accounts[0];
    assert!(account.inline_thread_extra.is_empty());
    assert_eq!(account.messages.len(), 3);
    assert_eq!(account.messages[2].id, older_id);
    assert_eq!(account.messages[2].thread_id.as_deref(), Some("gmail:2"));
    assert_eq!(account.next_page_offset, 3);
    assert_eq!(account.visible_message_indices(), vec![0, 2, 1]);
    assert_eq!(account.current_cache_snapshot().unwrap().messages.len(), 3);
}

#[test]
fn native_discovery_cannot_establish_a_new_cache_generation() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let seed = cached_message(&mut app);
    app.open_native_thread();
    let request = *app.accounts[0]
        .inline_thread_requests
        .keys()
        .next()
        .unwrap();
    app.handle_worker_event(event(
        request,
        WorkerEventKind::ThreadDiscovered {
            name: "INBOX".into(),
            page: MessagePage {
                messages: vec![inline_message(8, "Root", Some("a"))],
                offset: 0,
                next_offset: 1,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(82)),
            memberships: HashMap::from([(seed, "a".into())]),
        },
    ));
    let account = &app.accounts[0];
    assert_eq!(account.messages.len(), 1);
    assert!(account.messages[0].thread_id.is_none());
    assert_eq!(account.cache_identities["INBOX"], CacheIdentity::Imap(81));
    assert!(account.inline_thread_requests.is_empty());
}

#[test]
fn supplemental_thread_rows_restore_without_advancing_canonical_cursor() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    account.messages = vec![
        inline_message(10, "Reply", Some("a")),
        inline_message(9, "Other", None),
    ];
    let reply = inline_message(7, "Older reply", Some("a"));
    let reply_id = reply.id.clone();
    account.inline_thread_extra.insert(reply_id.clone());
    account.messages.push(reply);
    account.next_page_offset = 2;
    account.has_more = true;
    let snapshot = account.current_cache_snapshot().unwrap();
    assert_eq!(snapshot.messages.len(), 2);
    assert_eq!(snapshot.thread_messages.len(), 1);
    account.remember_mailbox("INBOX".into(), snapshot);
    assert!(account.restore_cached_mailbox("INBOX"));
    assert_eq!(account.next_page_offset, 2);
    assert_eq!(account.canonical_messages().len(), 2);
    assert!(account.inline_thread_extra.contains(&reply_id));
    account.mark_disconnected();
    app.accounts[0].message_index = 0;
    app.open_native_thread();
    assert_eq!(app.accounts[0].visible_message_indices(), vec![0, 2, 1]);
}

#[test]
fn search_index_includes_recipients_and_attachment_names_and_invalidates() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let account = &mut app.accounts[0];
    let mut message = inline_message(10, "Reply", None);
    message.to = "unique-recipient@example.org".into();
    message.attachment_names_hint = vec!["unique-report.pdf".into()].into_boxed_slice();
    account.messages = vec![message];
    account.search_mode = crate::config::MailSearchMode::Strict;
    account.search_query = "unique-recipient".into();
    assert_eq!(account.visible_message_indices(), vec![0]);
    account.search_query = "unique-report.pdf".into();
    let rows = account.visible_message_indices_shared();
    assert_eq!(rows.as_slice(), &[0]);
    assert!(Arc::ptr_eq(
        &rows,
        &account.visible_message_indices_shared()
    ));
    account.messages[0].attachment_names_hint = Box::default();
    assert!(account.visible_message_indices().is_empty());
}

#[test]
fn imap_capability_keeps_local_search_editor() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].capabilities = Some(Capabilities::IMAP_BASIC);
    app.begin_search();
    assert!(app.accounts[0].search_editing);
    assert!(app.accounts[0].native_view.is_none());
}

#[test]
fn unverified_cached_message_opens_forward_composer_without_waiting_for_sync() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    app.accounts[0].unverified_mailboxes.insert("INBOX".into());
    let id = cached_message(&mut app);

    app.begin_forward();

    let composer = app.composer.as_ref().expect("editor must open immediately");
    assert_eq!(composer.subject, "Fwd: Safe offline message");
    assert!(composer.original_loading);
    assert_eq!(app.pending_compose.as_ref().unwrap().message_id, id);
    assert_eq!(app.pending_compose.as_ref().unwrap().request_id, 0);
    // A partial forward cannot accidentally drop the original attachments.
    assert!(composer.clone().prepare_send_preview().is_err());
    app.send_composer();
    assert!(app.composer.is_some());
}

// fixture() has no status/priority worker: PrepareCompose runs on the
// foreground worker and its completion carries a generation tag. Dispatch it
// through the production generation guard, just as the runtime does.
fn deliver_foreground_compose_result(app: &mut App, rx: &Receiver<RuntimeEvent>, request_id: u64) {
    assert_ne!(request_id, 0, "compose request must have been queued");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let runtime_event = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("foreground compose request must complete");
        let RuntimeEvent::ForegroundWorker { generation, event } = runtime_event else {
            continue;
        };
        if event.request_id != request_id {
            continue;
        }
        assert_eq!(event.account, 0);
        assert_eq!(generation, app.accounts[0].foreground_generation);
        assert!(matches!(
            &event.kind,
            WorkerEventKind::ComposePrepared { .. }
        ));
        app.handle_foreground_worker_event(generation, event);
        break;
    }
}

#[test]
fn offline_cached_forward_prepares_without_server_verification() {
    let (_root, mut app, rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    let id = cached_message(&mut app);
    let cache = crate::cache::RawStore {
        dir: _root.path().join("cached-original-mime"),
    };
    let raw = b"From: friend@example.org\r\nSubject: Safe offline message\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nsource body";
    cache
        .write("INBOX", &CacheIdentity::Imap(81), &id, raw)
        .unwrap();
    app.accounts[0].raw_store = Some(cache);
    app.accounts[0].capabilities = None;
    app.accounts[0].unverified_mailboxes.insert("INBOX".into());

    app.begin_forward();
    assert!(app.composer.as_ref().unwrap().original_loading);
    let request_id = app.pending_compose.as_ref().unwrap().request_id;
    assert_ne!(request_id, 0);
    // Worker may read a generation-scoped disk snapshot without connecting.
    deliver_foreground_compose_result(&mut app, &rx, request_id);
    let composer = app.composer.as_ref().unwrap();
    assert!(!composer.original_loading);
    assert!(composer.body.contains("source body"));
    assert_eq!(composer.forwarded_raw.as_deref(), Some(raw.as_slice()));
}

#[test]
fn startup_cache_miss_waits_for_verified_generation_and_rejects_uid_reuse() {
    let (_root, mut app, rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    let _id = cached_message(&mut app);
    app.accounts[0].raw_store = Some(crate::cache::RawStore {
        dir: _root.path().join("empty-raw-store"),
    });
    app.accounts[0].unverified_mailboxes.insert("INBOX".into());
    app.begin_forward();
    let request_id = app.pending_compose.as_ref().unwrap().request_id;
    deliver_foreground_compose_result(&mut app, &rx, request_id);
    assert_eq!(app.pending_compose.as_ref().unwrap().request_id, 0);
    assert!(app.composer.as_ref().unwrap().original_loading);

    // A new UIDVALIDITY means the cached UID could now point to a stranger's
    // mail. The original composer stays editable, but cannot fetch or send.
    app.accounts[0]
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(82));
    app.accounts[0].unverified_mailboxes.remove("INBOX");
    app.try_prepare_open_composer();
    assert!(app.pending_compose.is_none());
    assert!(app.composer.as_ref().unwrap().original_loading);
    app.send_composer();
    assert!(app.composer.is_some());
}

#[test]
fn late_forward_mime_merges_below_users_typing_and_keeps_attachments() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    let id = cached_message(&mut app);
    app.begin_forward();
    let request_id = app.pending_compose.as_ref().unwrap().request_id;
    let raw = b"From: friend@example.org\r\nSubject: Safe offline message\r\n\r\noriginal contents";
    app.composer.as_mut().unwrap().body = "My introduction\n".into();
    app.composer.as_mut().unwrap().to = "someone@example.net".into();
    let prepared = Composer::forward(&app.accounts[0].messages[0], raw.to_vec()).unwrap();
    app.handle_worker_event(event(
        request_id,
        WorkerEventKind::ComposePrepared {
            id,
            result: Ok(Box::new(prepared)),
        },
    ));
    let composer = app.composer.as_ref().unwrap();
    assert!(composer.body.starts_with("My introduction"));
    assert!(composer.body.contains("original contents"));
    assert_eq!(composer.to, "someone@example.net");
    assert_eq!(composer.forwarded_raw.as_deref(), Some(raw.as_slice()));
    assert!(!composer.original_loading);
    assert!(app.pending_compose.is_none());
}

#[test]
fn late_reply_mime_fills_reply_to_only_when_recipient_untouched() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    let id = cached_message(&mut app);
    let intent = ComposeIntent::Reply {
        quote: true,
        audience: ReplyAudience::Sender,
    };
    app.begin_compose_from_selected(intent);
    let request_id = app.pending_compose.as_ref().unwrap().request_id;
    let raw = b"From: friend@example.org\r\nReply-To: correct@example.org\r\nSubject: Safe offline message\r\n\r\nquoted text";
    let prepared = Composer::prepare_original(
        &app.accounts[0].messages[0],
        id.clone(),
        raw.to_vec(),
        intent,
        &[],
    )
    .unwrap();
    app.composer.as_mut().unwrap().body = "Typed reply\n".into();
    app.handle_worker_event(event(
        request_id,
        WorkerEventKind::ComposePrepared {
            id,
            result: Ok(Box::new(prepared)),
        },
    ));
    let composer = app.composer.as_ref().unwrap();
    assert!(composer.to.contains("correct@example.org"));
    assert!(composer.body.starts_with("Typed reply"));
    assert!(composer.body.contains("quoted text"));
    assert!(!composer.original_loading);
}

#[test]
fn late_reply_mime_preserves_named_recipients_and_user_edits() {
    for audience in [ReplyAudience::Sender, ReplyAudience::All] {
        for edited in [false, true] {
            let (_root, mut app, _rx) = fixture();
            online(&mut app);
            app.accounts[0].outgoing_configured = true;
            let id = cached_message(&mut app);
            let raw = b"From: James Schneider <james@example.org>\r\nTo: Reviewer <reviewer@example.org>\r\nSubject: Safe offline message\r\n\nquoted text";
            app.accounts[0].messages[0] = crate::mail::parse_summary(
                id.clone(),
                raw,
                raw.len() as u64,
                MessageFlags::empty(),
            )
            .unwrap();
            let intent = ComposeIntent::Reply {
                quote: true,
                audience,
            };
            app.begin_compose_from_selected(intent);
            let request_id = app.pending_compose.as_ref().unwrap().request_id;
            assert_eq!(
                app.composer.as_ref().unwrap().to,
                "James Schneider <james@example.org>"
            );
            if edited {
                app.composer.as_mut().unwrap().to = "My Choice <choice@example.org>".into();
            }
            let prepared = Composer::prepare_original(
                &app.accounts[0].messages[0],
                id.clone(),
                raw.to_vec(),
                intent,
                &[],
            )
            .unwrap();
            app.handle_worker_event(event(
                request_id,
                WorkerEventKind::ComposePrepared {
                    id,
                    result: Ok(Box::new(prepared)),
                },
            ));
            let composer = app.composer.as_ref().unwrap();
            assert_eq!(
                composer.to,
                if edited {
                    "My Choice <choice@example.org>"
                } else {
                    "James Schneider <james@example.org>"
                }
            );
            if audience == ReplyAudience::All {
                assert_eq!(composer.cc, "Reviewer <reviewer@example.org>");
            }
            assert!(!composer.original_loading);
        }
    }
}

#[test]
fn quoted_reply_opens_immediately_from_in_memory_cached_body() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    let id = cached_message(&mut app);
    let raw =
        b"From: friend@example.org\r\nSubject: Safe offline message\r\n\r\nlocally cached quote";
    let body = crate::mail::parse_body(id.clone(), raw).unwrap();
    app.accounts[0].bodies.insert(id, body);
    app.accounts[0].unverified_mailboxes.insert("INBOX".into());
    app.begin_reply(true);
    let composer = app.composer.as_ref().unwrap();
    assert!(composer.original_loading);
    assert!(composer.body.contains("> locally cached quote"));
}

#[test]
fn verified_matching_uidvalidity_can_retry_a_pending_cache_miss() {
    let (_root, mut app, rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    cached_message(&mut app);
    app.accounts[0].raw_store = Some(crate::cache::RawStore {
        dir: _root.path().join("cache-miss"),
    });
    app.accounts[0].unverified_mailboxes.insert("INBOX".into());
    app.begin_forward();
    let id = app.pending_compose.as_ref().unwrap().request_id;
    // Finish only the cache-only attempt. It must not fetch a stale UID.
    deliver_foreground_compose_result(&mut app, &rx, id);
    assert_eq!(app.pending_compose.as_ref().unwrap().request_id, 0);
    app.accounts[0].unverified_mailboxes.remove("INBOX");
    app.try_prepare_open_composer();
    let pending = app.pending_compose.as_ref().unwrap();
    assert_ne!(pending.request_id, 0);
    assert!(!pending.cache_only);
    assert!(app.composer.as_ref().unwrap().original_loading);
}

#[test]
fn postponed_partial_forward_retains_original_baseline_for_safe_merge() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    app.accounts[0].outgoing_configured = true;
    let _id = cached_message(&mut app);
    app.begin_forward();
    let mut draft = app.composer.take().unwrap();
    draft.body = "My unsent work\n\n".into();
    let persisted = serde_json::to_vec(&draft).unwrap();
    let recovered: Composer = serde_json::from_slice(&persisted).unwrap();
    assert_eq!(recovered.body, "My unsent work\n\n");
    let source = recovered.original_source.as_ref().unwrap();
    assert_eq!(source.initial_body, "\n\n");
    let pending = PendingCompose {
        account: 0,
        request_id: 123,
        message_id: source.summary.id.clone(),
        intent: source.intent,
        mailbox: source.mailbox.clone(),
        summary: source.summary.clone(),
        cache_identity: source.cache_identity.clone(),
        cache_only: false,
        initial_body: source.initial_body.clone(),
    };
    let raw = b"From: friend@example.org\r\nSubject: Safe offline message\r\n\r\nforwarded text";
    let prepared = Composer::forward(&pending.summary, raw.to_vec()).unwrap();
    let mut recovered = recovered;
    App::merge_prepared_compose(&mut recovered, prepared, &pending);
    assert!(recovered.body.starts_with("My unsent work"));
    assert!(recovered.body.contains("forwarded text"));
}

#[test]
fn replayed_seen_flags_do_not_change_server_mailbox_counts() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.capabilities = None;
    account.unverified_mailboxes.insert("INBOX".into());
    account.mailboxes[0].total = 5_000;
    account.mailboxes[0].unread = 350;
    assert!(account.request_seen(id.clone(), true));
    assert_eq!(account.mailboxes[0].unread, 349);
    assert_eq!(account.server_count_snapshot()[0].unread, 350);

    // A refresh or a later page may carry the original server flag again.
    // Reapplying the same journal preference must not subtract another one.
    for _ in 0..3 {
        account.messages[0].flags.set(MessageFlags::SEEN, false);
        account.overlay_deferred_seen();
        assert!(!account.messages[0].unread());
        assert_eq!(account.mailboxes[0].unread, 349);
    }
    assert!(account.request_seen(id, false));
    assert_eq!(account.mailboxes[0].unread, 350);
    assert_eq!(account.server_count_snapshot()[0].unread, 350);
}

#[test]
fn stale_status_cannot_overwrite_optimistic_seen_count() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.capabilities = None; // Only inject correlated events in this test.
    account.mailboxes[0].total = 5_000;
    account.mailboxes[0].unread = 350;
    account.status_requests.start(
        80_001,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Refresh,
        },
    );
    account.apply_seen_flag(&id, true);
    app.handle_worker_event(event(
        80_001,
        WorkerEventKind::MailboxStatus {
            name: "INBOX".into(),
            total: 5_000,
            unread: 350,
            inbox: None,
        },
    ));
    assert_eq!(app.accounts[0].mailboxes[0].unread, 349);
    assert_eq!(app.accounts[0].server_count_snapshot()[0].unread, 350);

    // A new, post-mutation server observation replaces the estimate, even
    // if another client changed more flags than our one local operation.
    app.accounts[0].status_requests.start(
        80_002,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Reconcile,
        },
    );
    app.handle_worker_event(event(
        80_002,
        WorkerEventKind::MailboxStatus {
            name: "INBOX".into(),
            total: 5_000,
            unread: 340,
            inbox: None,
        },
    ));
    let account = &app.accounts[0];
    assert_eq!(account.mailboxes[0].unread, 340);
    assert_eq!(account.server_count_snapshot()[0].unread, 340);
    assert!(account.count_baselines.is_empty());
}

#[test]
fn pending_seen_ack_reconciles_original_folder_after_navigation() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.capabilities = None;
    account.mailboxes[0].total = 500;
    account.mailboxes[0].unread = 50;
    account
        .pending_seen_counts
        .insert(80_003, ("INBOX".into(), id.clone(), true));
    account.apply_seen_flag(&id, true);
    account.current_mailbox = Some("Sent".into());
    account.pending_seen.clear();
    account.messages[0].flags.set(MessageFlags::SEEN, false);
    app.handle_worker_event(event(
        80_003,
        WorkerEventKind::SeenChanged { id, seen: true },
    ));
    let account = &app.accounts[0];
    assert!(account.pending_seen_counts.is_empty());
    assert!(account.messages[0].unread()); // ACK is not for this folder.
    assert_eq!(account.mailboxes[0].unread, 49);
    assert_eq!(account.server_count_snapshot()[0].unread, 50);
}

#[test]
fn mailbox_list_and_status_preserve_pending_local_count_until_reconciliation() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let id = cached_message(&mut app);
    let account = &mut app.accounts[0];
    account.capabilities = None;
    account.unverified_mailboxes.insert("INBOX".into());
    account.mailboxes[0].total = 500;
    account.mailboxes[0].unread = 50;
    let server = account.mailboxes[0].clone();
    assert!(account.request_seen(id, true));
    account.reconcile_mailbox_list(vec![server]);
    assert_eq!(account.mailboxes[0].unread, 49);
    account.status_requests.start(
        80_004,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Reconcile,
        },
    );
    app.handle_worker_event(event(
        80_004,
        WorkerEventKind::MailboxStatus {
            name: "INBOX".into(),
            total: 500,
            unread: 50,
            inbox: None,
        },
    ));
    assert_eq!(app.accounts[0].mailboxes[0].unread, 49);
    assert!(!app.accounts[0].status_requests.busy());
    app.accounts[0].deferred_seen.clear();
    app.accounts[0].status_requests.start(
        80_005,
        StatusRequest {
            name: "INBOX".into(),
            reason: StatusReason::Reconcile,
        },
    );
    app.handle_worker_event(event(
        80_005,
        WorkerEventKind::MailboxStatus {
            name: "INBOX".into(),
            total: 500,
            unread: 49,
            inbox: None,
        },
    ));
    assert_eq!(app.accounts[0].mailboxes[0].unread, 49);
    assert!(app.accounts[0].count_baselines.is_empty());
}

#[test]
fn unchanged_status_does_not_request_frame_but_completes_request() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    // Isolate dispatch from real worker requests.
    app.accounts[0].capabilities = None;
    for (request_id, unread, redraw) in [(90_001, 1, false), (90_002, 0, true)] {
        app.accounts[0].status_requests.start(
            request_id,
            StatusRequest {
                name: "INBOX".into(),
                reason: StatusReason::Reconcile,
            },
        );
        assert_eq!(
            app.handle_worker_event_redraw(event(
                request_id,
                WorkerEventKind::MailboxStatus {
                    name: "INBOX".into(),
                    total: 1,
                    unread,
                    inbox: None,
                }
            )),
            redraw
        );
        assert!(!app.accounts[0].status_requests.busy());
        assert_eq!(app.accounts[0].mailboxes[0].unread, unread);
    }
}

#[test]
fn stale_worker_and_image_completions_do_not_request_frames() {
    let (_root, mut app, _rx) = fixture();
    online(&mut app);
    let stale_generation = app.accounts[0].foreground_generation.wrapping_add(1);
    assert!(!app.handle_foreground_worker_event(stale_generation, error(90_003, "stale")));
    assert!(
        !app.handle_mail_image_event(crate::mail_image::MailImageEvent {
            source: "https://example.invalid/stale.png".into(),
            result: Err("stale".into()),
        })
    );
}

#[test]
fn repeated_non_imap_seen_toggles_coalesce_while_write_is_in_flight() {
    let (_root, mut app) = super::test_support::bulk_seen_fixture();
    let account = app.account_mut().unwrap();
    account.cache_identities.clear();
    account.unverified_mailboxes.clear();
    let id = account.messages[0].id.clone();
    let mailbox = "INBOX".to_owned();
    account.pending_seen.insert(id.clone(), 123);
    account.pending_seen_counts.insert(123, (mailbox.clone(), id.clone(), true));
    account.apply_seen_flag(&id, true);

    for _ in 0..100 {
        assert!(account.request_seen(id.clone(), false));
        assert!(account.messages[0].unread());
        assert_eq!(account.queued_seen.len(), 1);
        assert!(account.request_seen(id.clone(), true));
        assert!(!account.messages[0].unread());
        assert!(account.queued_seen.is_empty());
    }
    assert!(account.request_seen(id.clone(), false));
    assert!(!account.queued_seen[&(mailbox, id.clone())].seen);
    account.overlay_deferred_seen();
    assert!(account.messages[0].unread());
    assert_eq!(account.pending_seen_counts.len(), 1);
}
