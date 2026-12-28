use super::*;
use crate::app::Command;
use crate::outgoing::outbox::{QueuedSend, SendState, Store};

fn fixture() -> (tempfile::TempDir, App) {
    let (root, mut app) = super::super::test_support::local_account_fixture();
    app.background_quit_allowed = true;
    app.accounts[0].from = "sender@example.org".into();
    app.accounts[0].outbox.clear();
    app.accounts[0].outbox_store = Some(Store::for_test(root.path().join("outbox.json")));
    (root, app)
}

fn composer() -> Composer {
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.subject = "Background delivery".into();
    composer.body = "Keep the exact message".into();
    composer
}

#[test]
fn normal_quit_needs_no_background_process() {
    let (_root, mut app) = fixture();
    app.handle_command(Command::Quit);
    assert!(app.should_quit);
    assert!(!app.has_background_mail_work());
}

#[test]
fn quit_with_posted_seen_request_leaves_original_worker_to_drain() {
    let (root, mut app) = fixture();
    let request = app.accounts[0]
        .worker
        .post(ActionKind::SetSeen {
            mailbox: "INBOX".into(),
            id: MessageId("test-message".into()),
            seen: true,
        })
        .unwrap();
    app.handle_command(Command::Quit);
    assert!(app.should_quit);
    assert!(app.has_background_mail_work());
    app.accounts[0].worker.acknowledge_foreground_event(request);
    assert!(!app.has_background_mail_work());
    drop(app);
    drop(root);
}

#[test]
fn quit_during_send_grace_persists_message_but_does_not_send_early() {
    let (root, mut app) = fixture();
    app.accounts[0].capabilities = Some(Capabilities::MAILDIR);
    app.detached_send = Some(DetachedSend {
        autocrypt: None,
        account: 0,
        composer: composer(),
        resumed_local_draft: false,
    });
    assert!(app.accounts[0].stage_send_undo());
    app.handle_command(Command::Quit);
    assert!(app.should_quit);
    assert!(app.detached_send.is_none());
    assert!(app.send_grace_deadline().is_none());
    assert_eq!(app.accounts[0].outbox.len(), 1);
    assert_eq!(app.accounts[0].outbox[0].state, SendState::Queued);
    assert!(!app.accounts[0].outbox[0].remaining_delay().is_zero());
    app.accounts[0].pump_outbox();
    assert!(app.accounts[0].inflight_outbox.is_empty());
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.path().join("outbox.json")).unwrap()).unwrap();
    assert_eq!(
        stored["messages"][0]["message"]["body"],
        "Keep the exact message"
    );
    assert!(stored["messages"][0]["not_before_ms"].as_u64().is_some());
}

#[test]
fn interrupted_submitted_send_is_needs_review_not_queued_for_retry() {
    let (root, mut app) = fixture();
    let composer = composer();
    let message =
        super::super::compose_util::outgoing_from_composer(&composer, &app.accounts[0].from)
            .unwrap();
    app.pending_send_recovery = Some(QueuedSend::new(message, None, None, None).unwrap());
    app.pending_send = Some((0, 81));
    app.detached_send = Some(DetachedSend {
        autocrypt: None,
        account: 0,
        composer,
        resumed_local_draft: false,
    });
    app.handle_command(Command::Quit);
    assert!(app.should_quit);
    assert_eq!(app.accounts[0].outbox[0].state, SendState::NeedsReview);
    assert!(app.accounts[0].inflight_outbox.contains_key(&81));
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.path().join("outbox.json")).unwrap()).unwrap();
    assert_eq!(stored["messages"][0]["state"], "NeedsReview");
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 81,
        kind: WorkerEventKind::Error("SMTP connection closed after DATA".into()),
    });
    assert!(app.pending_send.is_none());
    assert!(app.detached_send.is_none());
    assert_eq!(app.accounts[0].outbox.len(), 1);
    assert_eq!(app.accounts[0].outbox[0].state, SendState::NeedsReview);
}

#[test]
fn failed_durable_send_checkpoint_keeps_foreground_and_draft() {
    let (_root, mut app) = fixture();
    app.accounts[0].outbox_store = None;
    app.detached_send = Some(DetachedSend {
        autocrypt: None,
        account: 0,
        composer: composer(),
        resumed_local_draft: false,
    });
    assert!(app.accounts[0].stage_send_undo());
    app.handle_command(Command::Quit);
    assert!(!app.should_quit);
    assert!(app.detached_send.is_some());
    assert!(app.send_grace_deadline().is_some());
}

#[test]
fn future_scheduled_email_keeps_background_session_alive_offline() {
    let (_root, mut app) = fixture();
    let message = super::super::compose_util::outgoing_from_composer(&composer(), &app.accounts[0].from).unwrap();
    let mut queued = QueuedSend::new(message, None, None, None).unwrap();
    queued.defer_until(Instant::now() + Duration::from_secs(3600));
    app.accounts[0].outbox.push(queued);
    app.accounts[0].capabilities = None;
    assert!(app.has_scheduled_background_work());
    assert!(app.has_background_mail_work());
}

#[test]
fn native_schedule_ack_is_never_replayed_as_a_local_send() {
    let (_root, mut app) = fixture();
    let message = super::super::compose_util::outgoing_from_composer(&composer(), &app.accounts[0].from).unwrap();
    let mut queued = QueuedSend::new(message, None, None, None).unwrap();
    queued.defer_until(Instant::now() + Duration::from_secs(3600));
    queued.try_server_schedule = true;
    queued.state = SendState::NeedsReview;
    app.accounts[0].inflight_outbox.insert(101, queued.id.clone());
    app.accounts[0].outbox.push(queued);
    app.handle_worker_event(WorkerEvent { account: 0, request_id: 101,
        kind: WorkerEventKind::ScheduleSubmitted(Ok(Some(
            r#"{"accountId":"a","id":"s","verified":true,"filed":true}"#.into()))) });
    let entry = &app.accounts[0].outbox[0];
    assert_eq!(entry.state, SendState::ServerScheduled);
    assert!(entry.server_submission.is_some());
    assert!(!entry.try_server_schedule);
    assert!(!app.has_scheduled_background_work());
}

#[test]
fn unsupported_schedule_falls_back_without_sending_early() {
    let (_root, mut app) = fixture();
    let message = super::super::compose_util::outgoing_from_composer(&composer(), &app.accounts[0].from).unwrap();
    let mut queued = QueuedSend::new(message, None, None, None).unwrap();
    queued.defer_until(Instant::now() + Duration::from_secs(3600));
    queued.try_server_schedule = true;
    queued.state = SendState::NeedsReview;
    app.accounts[0].inflight_outbox.insert(103, queued.id.clone());
    app.accounts[0].outbox.push(queued);
    app.handle_worker_event(WorkerEvent { account: 0, request_id: 103,
        kind: WorkerEventKind::ScheduleSubmitted(Ok(None)) });
    assert_eq!(app.accounts[0].outbox[0].state, SendState::Queued);
    assert!(!app.accounts[0].outbox[0].try_server_schedule);
    assert!(app.has_scheduled_background_work());
    app.accounts[0].capabilities = Some(Capabilities::MAILDIR);
    app.accounts[0].pump_outbox();
    assert!(app.accounts[0].inflight_outbox.is_empty());
}
