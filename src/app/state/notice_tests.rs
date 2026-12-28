use super::*;

#[test]
fn offline_warning_banner_tracks_live_queue_instead_of_startup_snapshot() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(
            root.path().to_path_buf(),
        )),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let baseline = app.visible_warnings();
    let entry = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 12,
        ids: vec![MessageId("imap-uid:12:34".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::Queued,
    };
    app.accounts[0].deferred_mutations.push(entry);
    assert!(
        app.visible_warnings()
            .iter()
            .any(|warning| warning.contains("queued for deletion"))
    );
    app.accounts[0].deferred_mutations[0].state = DeferredMutationState::NeedsReview;
    let warnings = app.visible_warnings();
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.contains("queued for deletion"))
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("manual review"))
    );
    app.accounts[0].deferred_mutations.clear();
    assert_eq!(app.visible_warnings(), baseline);
}

#[test]
fn online_delete_and_inflight_journal_never_flash_a_notice() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    app.accounts[0].capabilities = Some(crate::model::Capabilities::MAILDIR);
    let entry = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 12,
        ids: vec![MessageId("imap-uid:12:34".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::Queued,
    };
    app.accounts[0].deferred_mutations.push(entry.clone());
    assert!(
        app.visible_warnings().is_empty(),
        "online Queued is not offline"
    );
    app.accounts[0].deferred_mutations[0].state = DeferredMutationState::NeedsReview;
    app.accounts[0]
        .inflight_deferred_mutations
        .insert(45, entry);
    assert!(
        app.visible_warnings().is_empty(),
        "inflight is not uncertain"
    );
    app.accounts[0].inflight_deferred_mutations.clear();
    assert!(
        app.visible_warnings()
            .iter()
            .any(|line| line.contains("manual review"))
    );
    app.inspect_warnings();
    assert!(app.visible_warnings().is_empty());
    assert!(
        app.all_warnings()
            .iter()
            .any(|line| line.contains("NOT retry"))
    );
    app.accounts[0].deferred_mutations.clear();
    assert!(app.visible_warnings().is_empty());
}

#[test]
fn offline_delete_notice_is_amber_acknowledgeable_and_reappears_for_new_work() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    let entry = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 12,
        ids: vec![MessageId("imap-uid:12:34".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::Queued,
    };
    app.accounts[0]
        .offline_notice_mutations
        .insert(super::mutation_notice_key(&entry));
    app.accounts[0].deferred_mutations.push(entry);
    assert!(
        app.visible_warnings()
            .iter()
            .any(|line| line.contains("1 email queued for deletion"))
    );
    assert!(
        app.warning_banner_label()
            .is_some_and(|label| label.trim() == crate::ui::NOTICE_HAZARD_ICON)
    );
    app.handle_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('!'),
        crossterm::event::KeyModifiers::NONE,
    ));
    assert!(app.show_startup_warnings);
    assert!(
        app.visible_warnings().is_empty(),
        "ack clears the banner immediately"
    );
    assert!(
        app.all_warnings()
            .iter()
            .any(|line| line.contains("queued for deletion"))
    );
    app.show_startup_warnings = false;
    app.accounts[0].capabilities = Some(crate::model::Capabilities::MAILDIR);
    assert!(app.visible_warnings().is_empty(), "ack survives reconnect");
    let next = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 12,
        ids: vec![MessageId("imap-uid:12:35".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::Queued,
    };
    app.accounts[0]
        .offline_notice_mutations
        .insert(super::mutation_notice_key(&next));
    app.accounts[0].deferred_mutations.push(next);
    assert!(
        !app.visible_warnings().is_empty(),
        "new offline work deserves a new notice"
    );
    app.inspect_warnings();
    app.show_startup_warnings = false;
    app.accounts[0].deferred_mutations.remove(0);
    assert!(
        app.visible_warnings().is_empty(),
        "shrinking an acknowledged queue is not a new notice"
    );
    app.accounts[0].deferred_mutations.clear();
    assert!(
        app.visible_warnings().is_empty(),
        "completed queue clears the banner"
    );
    assert!(
        app.warning_banner_label().is_none(),
        "no active notices means no hazard icon"
    );
}

#[test]
fn offline_outbox_notice_clears_only_after_confirmed_send() {
    use crate::outgoing::outbox::{QueuedSend, SendState, Store};
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    let message = crate::model::OutgoingMessage {
        from: "sender@example.org".into(),
        to: "friend@example.net".into(),
        cc: String::new(),
        bcc: String::new(),
        subject: "Offline".into(),
        body: "Body".into(),
        html_body: None,
        attachments: vec![],
        custom_headers: vec![],
        in_reply_to: None,
        references: vec![],
        openpgp: None,
    };
    let entry = QueuedSend::new(message, None, None, None).unwrap();
    let id = entry.id.clone();
    app.accounts[0].offline_notice_sends.insert(id.clone());
    app.accounts[0].outbox.push(entry);
    app.accounts[0].outbox[0].defer_until(Instant::now() + Duration::from_secs(3600));
    assert!(!app.visible_warnings().iter().any(|line| line.contains("queued for sending")),
        "future scheduled mail is not offline synchronization work");
    app.accounts[0].outbox[0].not_before_ms = None;
    assert!(
        app.visible_warnings()
            .iter()
            .any(|line| line.contains("queued for sending"))
    );
    app.accounts[0].capabilities = Some(crate::model::Capabilities::MAILDIR);
    app.accounts[0].outbox[0].state = SendState::NeedsReview;
    let store = Store::for_test(root.path().join("outbox.json"));
    store.save(&app.accounts[0].outbox).unwrap();
    app.accounts[0].outbox_store = Some(store);
    app.accounts[0].inflight_outbox.insert(55, id);
    assert!(
        app.visible_warnings()
            .iter()
            .any(|line| line.contains("awaiting server confirmation"))
    );
    let _ = app.accounts[0].finish_outbox(55, true);
    assert!(
        app.visible_warnings().is_empty(),
        "SMTP ACK clears the notice"
    );
}

#[test]
fn completed_journal_checkpoint_retry_preserves_unresolved_work_and_never_posts() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState, Writer};
    use crate::outgoing::outbox::{QueuedSend, SendState, Store};
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    let make_mutation = |uid| DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId(format!("imap-uid:1:{uid}"))],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::NeedsReview,
    };
    let make_send = |subject: &str| {
        let mut entry = QueuedSend::new(
            crate::model::OutgoingMessage {
                from: "sender@example.org".into(),
                to: "friend@example.net".into(),
                cc: String::new(),
                bcc: String::new(),
                subject: subject.into(),
                body: "Body".into(),
                html_body: None,
                attachments: vec![],
                custom_headers: vec![],
                in_reply_to: None,
                references: vec![],
                openpgp: None,
            },
            None,
            None,
            None,
        )
        .unwrap();
        entry.state = SendState::NeedsReview;
        entry
    };
    let completed_mutation = make_mutation(1);
    let uncertain_mutation = make_mutation(2);
    let completed_send = make_send("Completed");
    let uncertain_send = make_send("Uncertain");
    let mutation_path = root.path().join("mutations.json");
    let outbox_path = root.path().join("outbox.json");
    let writer = Writer::for_test_mutations(mutation_path.clone());
    let store = Store::for_test(outbox_path.clone());
    let account = &mut app.accounts[0];
    account.deferred_mutations = vec![completed_mutation.clone(), uncertain_mutation.clone()];
    account.outbox = vec![completed_send.clone(), uncertain_send.clone()];
    writer.save_mutations(&account.deferred_mutations).unwrap();
    store.save(&account.outbox).unwrap();
    account.cache_writer = Some(writer);
    account.outbox_store = Some(store);
    account
        .inflight_deferred_mutations
        .insert(42, completed_mutation);
    account
        .inflight_outbox
        .insert(43, completed_send.id.clone());

    // Keep the original durable images and deterministically fail atomic
    // replacement on every platform, independent of user privileges.
    let mutation_backup = mutation_path.with_extension("bak");
    let outbox_backup = outbox_path.with_extension("bak");
    for (path, backup) in [
        (&mutation_path, &mutation_backup),
        (&outbox_path, &outbox_backup),
    ] {
        std::fs::rename(path, backup).unwrap();
        std::fs::create_dir(path).unwrap();
    }

    assert!(app.accounts[0].finish_deferred_mutation(42, true));
    assert_eq!(
        app.accounts[0].finish_outbox(43, true).unwrap().id,
        completed_send.id
    );
    assert!(app.accounts[0].mutation_checkpoint_error.is_some());
    assert!(app.accounts[0].outbox_checkpoint_error.is_some());
    assert_eq!(
        app.accounts[0].deferred_mutations,
        vec![uncertain_mutation.clone()]
    );
    assert_eq!(app.accounts[0].outbox.len(), 1);
    assert_eq!(app.accounts[0].outbox[0].id, uncertain_send.id);
    assert!(app.accounts[0].inflight_deferred_mutations.is_empty());
    assert!(app.accounts[0].inflight_outbox.is_empty());
    assert!(
        app.all_warnings()
            .iter()
            .any(|warning| warning.contains("journal checkpoint failed"))
    );
    assert!(
        app.all_warnings()
            .iter()
            .any(|warning| warning.contains("Outbox checkpoint failed"))
    );

    // Repeated local checkpoint failure must not erase unresolved entries,
    // resurrect completed entries in memory, or enqueue a network request.
    app.retry_completed_journal_checkpoints();
    assert!(app.accounts[0].mutation_checkpoint_error.is_some());
    assert!(app.accounts[0].outbox_checkpoint_error.is_some());
    assert!(app.accounts[0].inflight_deferred_mutations.is_empty());
    assert!(app.accounts[0].inflight_outbox.is_empty());

    for (path, backup) in [
        (&mutation_path, &mutation_backup),
        (&outbox_path, &outbox_backup),
    ] {
        std::fs::remove_dir(path).unwrap();
        std::fs::rename(backup, path).unwrap();
    }
    assert!(app.retry_completed_journal_checkpoints());
    assert!(app.accounts[0].mutation_checkpoint_error.is_none());
    assert!(app.accounts[0].outbox_checkpoint_error.is_none());
    assert!(!app.retry_completed_journal_checkpoints());
    assert!(app.accounts[0].inflight_deferred_mutations.is_empty());
    assert!(app.accounts[0].inflight_outbox.is_empty());

    let mutations: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&mutation_path).unwrap()).unwrap();
    let outbox: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&outbox_path).unwrap()).unwrap();
    assert_eq!(
        mutations["entries"],
        serde_json::to_value(vec![uncertain_mutation]).unwrap()
    );
    assert_eq!(
        outbox["messages"],
        serde_json::to_value(vec![uncertain_send]).unwrap()
    );
}

#[test]
fn connection_failure_notices_do_not_flash_during_initial_login() {
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    assert!(app.visible_warnings().is_empty());
    app.accounts[0].mark_disconnected();
    assert!(
        app.visible_warnings()
            .iter()
            .any(|line| line.contains("connection unavailable"))
    );
    app.inspect_warnings();
    assert!(app.visible_warnings().is_empty());
    app.accounts[0].mark_disconnected();
    assert!(
        app.visible_warnings().is_empty(),
        "retry must not re-notify same outage"
    );
    app.accounts[0].offline_incident_active = false;
    app.accounts[0].capabilities = Some(crate::model::Capabilities::MAILDIR);
    assert!(app.visible_warnings().is_empty());
    app.accounts[0].mark_disconnected();
    assert!(
        !app.visible_warnings().is_empty(),
        "new outage should be visible"
    );
}

#[test]
fn warning_acknowledgment_survives_restart_without_mutating_the_journal() {
    use crate::app::state::notice_ack::NoticeAcknowledgments;
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let journal = root.path().join("ack.json");
    let entry = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId("imap-uid:1:4225".into())],
        kind: DeferredMutationKind::Move {
            destination: "[Gmail]/Trash".into(),
        },
        state: DeferredMutationState::NeedsReview,
    };
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let mut app = super::App::new(&config, vec![worker]);
    app.accounts[0].deferred_mutations.push(entry.clone());
    app.notice_ack_store = Some(NoticeAcknowledgments::for_test(journal.clone()));
    assert!(
        app.visible_warnings()
            .iter()
            .any(|line| line.contains("manual review"))
    );
    app.inspect_warnings();
    assert!(app.visible_warnings().is_empty());
    assert!(
        app.warning_banner_label().is_some(),
        "unresolved review stays visible even after acknowledgment"
    );
    assert_eq!(app.accounts[0].deferred_mutations, vec![entry.clone()]);

    let restored = NoticeAcknowledgments::for_test(journal).read().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let mut restarted = super::App::new(&config, vec![worker]);
    restarted.accounts[0].deferred_mutations.push(entry);
    restarted.acknowledged_warning_keys = restored;
    assert!(restarted.visible_warnings().is_empty());
    assert_eq!(restarted.manual_review_count(), 1);
    assert!(
        restarted
            .all_warnings()
            .iter()
            .any(|line| line.contains("manual review"))
    );
}

#[test]
fn dismissing_manual_review_preserves_its_durable_journal() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState, Writer};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("mutations.json");
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    let uncertain = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId("imap-uid:1:4225".into())],
        kind: DeferredMutationKind::Move {
            destination: "[Gmail]/Trash".into(),
        },
        state: DeferredMutationState::NeedsReview,
    };
    let queued = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId("imap-uid:1:4226".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::Queued,
    };
    let writer = Writer::for_test_mutations(journal.clone());
    writer
        .save_mutations(&[uncertain.clone(), queued.clone()])
        .unwrap();
    app.accounts[0].cache_writer = Some(writer);
    app.accounts[0].deferred_mutations = vec![uncertain.clone(), queued.clone()];
    app.inspect_warnings();
    let review_item = app
        .filtered_notices()
        .iter()
        .find_map(|row| row.review.clone())
        .unwrap();
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    assert!(app.manual_review_details().contains("[Gmail]/Trash"));
    assert!(app.manual_review_details().contains("imap-uid:1:4225"));
    app.handle_key(key(KeyCode::Enter));
    assert!(app.notices.detail.is_some());
    app.handle_key(key(KeyCode::Esc));
    app.handle_key(key(KeyCode::Char('d')));
    assert_eq!(app.notices.confirming.len(), 1);
    // Cancel once to prove no change is made without explicit confirmation.
    app.handle_key(key(KeyCode::Char('n')));
    assert_eq!(app.accounts[0].deferred_mutations.len(), 2);
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(app.accounts[0].deferred_mutations, vec![uncertain, queued]);
    let persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
    assert_eq!(persisted["entries"].as_array().unwrap().len(), 2);
    assert_eq!(
        app.manual_review_count(),
        1,
        "dismissing is not journal resolution"
    );
    assert_eq!(
        app.filtered_notices()
            .iter()
            .filter(|row| row.review.is_some())
            .count(),
        0
    );

    // The existing explicit journal-resolution path still works independently
    // of UI-only dismissal, after a user verifies what happened on the server.
    assert!(app.resolve_review_item(review_item));
    assert_eq!(app.manual_review_count(), 0);
    let persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
    assert_eq!(persisted["entries"].as_array().unwrap().len(), 1);
}

#[test]
fn manual_review_refuses_to_resolve_an_inflight_mutation() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let mut app = super::App::new(&config, vec![worker]);
    let entry = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId("imap-uid:1:4225".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::NeedsReview,
    };
    app.accounts[0].deferred_mutations.push(entry.clone());
    app.accounts[0]
        .inflight_deferred_mutations
        .insert(17, entry);
    assert_eq!(app.manual_review_count(), 0);
    app.handle_system_resume();
    assert_eq!(app.accounts[0].deferred_mutations.len(), 1);
    assert!(
        app.accounts[0]
            .inflight_deferred_mutations
            .contains_key(&17)
    );
}

#[test]
fn dismissing_uncertain_outbox_preserves_recovery_copy() {
    use crate::outgoing::outbox::{QueuedSend, SendState, Store};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    let message = crate::model::OutgoingMessage {
        from: "sender@example.org".into(),
        to: "recipient@example.net".into(),
        cc: String::new(),
        bcc: String::new(),
        subject: "Uncertain".into(),
        body: "Body".into(),
        html_body: None,
        attachments: vec![],
        custom_headers: vec![],
        in_reply_to: None,
        references: vec![],
        openpgp: None,
    };
    let mut entry = QueuedSend::new(message, None, None, None).unwrap();
    entry.state = SendState::NeedsReview;
    let path = root.path().join("outbox.json");
    let store = Store::for_test(path.clone());
    store.save(std::slice::from_ref(&entry)).unwrap();
    app.accounts[0].outbox_store = Some(store);
    app.accounts[0].outbox.push(entry);
    assert!(
        app.manual_review_details()
            .contains("recipient@example.net")
    );
    app.inspect_warnings();
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(key(KeyCode::Char('d')));
    assert_eq!(app.notices.confirming.len(), 1);
    assert_eq!(app.accounts[0].outbox.len(), 1);
    app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(app.accounts[0].outbox.len(), 1);
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["messages"].as_array().unwrap().len(), 1);
    assert!(app.accounts[0].inflight_outbox.is_empty());
    assert!(app.filtered_notices().is_empty());
    assert!(app.warning_banner_label().is_none());
}

#[test]
fn notices_newest_first_with_contacts_style_counts_and_visual_marks() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    for uid in [4225, 4226, 4227, 4228] {
        app.accounts[0].deferred_mutations.push(DeferredMutation {
            mailbox: "INBOX".into(),
            validity: 1,
            ids: vec![MessageId(format!("imap-uid:1:{uid}"))],
            kind: DeferredMutationKind::Move {
                destination: "[Gmail]/Trash".into(),
            },
            state: DeferredMutationState::NeedsReview,
        });
    }
    app.inspect_warnings();
    let rows = app.filtered_notices();
    assert_eq!(rows.len(), 4);
    assert!(
        rows[0].details.contains("4228"),
        "most recently observed entry first"
    );
    assert!(rows[3].details.contains("4225"));
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(key(KeyCode::Char('2')));
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.notices.selected, 2);
    app.handle_key(key(KeyCode::Char('g')));
    app.handle_key(key(KeyCode::Char('g')));
    assert_eq!(app.notices.selected, 0);
    app.handle_key(key(KeyCode::Char('V')));
    app.handle_key(key(KeyCode::Char('2')));
    app.handle_key(key(KeyCode::Char('j')));
    assert!(app.notices.in_visual_range(1));
    app.handle_key(key(KeyCode::Char(' ')));
    assert_eq!(app.notices.marked.len(), 3);
    app.handle_key(key(KeyCode::Esc));
    assert!(app.notices.marked.is_empty());
    assert!(app.show_startup_warnings);
}

#[test]
fn notices_bulk_dismissal_preserves_queued_and_review_work() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState, Writer};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("mutations.json");
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    let records = [4225, 4226, 4227]
        .into_iter()
        .map(|uid| DeferredMutation {
            mailbox: "INBOX".into(),
            validity: 1,
            ids: vec![MessageId(format!("imap-uid:1:{uid}"))],
            kind: DeferredMutationKind::Move {
                destination: "[Gmail]/Trash".into(),
            },
            state: if uid == 4227 {
                DeferredMutationState::Queued
            } else {
                DeferredMutationState::NeedsReview
            },
        })
        .collect::<Vec<_>>();
    let writer = Writer::for_test_mutations(journal.clone());
    writer.save_mutations(&records).unwrap();
    app.accounts[0].cache_writer = Some(writer);
    app.accounts[0].deferred_mutations = records.clone();
    app.inspect_warnings();
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    let rows = app.filtered_notices();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.iter().filter(|row| row.review.is_some()).count(), 2);
    // Select the two review rows, not the queued row.
    let review_indices = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.review.as_ref().map(|_| i))
        .collect::<Vec<_>>();
    assert_eq!(review_indices.len(), 2);
    app.notices
        .marked
        .extend(review_indices.iter().map(|&i| rows[i].id.clone()));
    app.handle_key(key(KeyCode::Char('d')));
    assert_eq!(app.notices.confirming.len(), 2);
    app.handle_key(key(KeyCode::Char('n')));
    assert_eq!(app.accounts[0].deferred_mutations, records);
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(app.accounts[0].deferred_mutations, records);
    let persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(journal).unwrap()).unwrap();
    assert_eq!(persisted["entries"].as_array().unwrap().len(), 3);
    assert_eq!(app.filtered_notices().len(), 1);
    assert_eq!(app.filtered_notices()[0].kind, "Queue");
    // Informational notices can be dismissed too, without canceling queued work.
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    assert!(app.filtered_notices().is_empty());
    assert!(app.warning_banner_label().is_none());
    assert_eq!(app.accounts[0].deferred_mutations, records);
    assert!(app.accounts[0].inflight_deferred_mutations.is_empty());
}

#[test]
fn uppercase_d_dismisses_marked_notices_immediately_without_touching_recovery_records() {
    use crate::app::state::notice_ack::NoticeAcknowledgments;
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState, Writer};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("mutations.json");
    let ack = root.path().join("ack.json");
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    let records = [4225, 4226, 4227]
        .into_iter()
        .map(|uid| DeferredMutation {
            mailbox: "INBOX".into(),
            validity: 1,
            ids: vec![MessageId(format!("imap-uid:1:{uid}"))],
            kind: DeferredMutationKind::Move {
                destination: "[Gmail]/Trash".into(),
            },
            state: DeferredMutationState::NeedsReview,
        })
        .collect::<Vec<_>>();
    let writer = Writer::for_test_mutations(journal.clone());
    writer.save_mutations(&records).unwrap();
    app.accounts[0].cache_writer = Some(writer);
    app.accounts[0].deferred_mutations = records.clone();
    app.notice_ack_store = Some(NoticeAcknowledgments::for_test(ack.clone()));
    app.inspect_warnings();

    let rows = app.filtered_notices();
    assert_eq!(rows.len(), 3);
    let dismissed = rows
        .iter()
        .take(2)
        .map(|row| row.id.clone())
        .collect::<Vec<_>>();
    app.notices.marked.extend(dismissed.iter().cloned());
    app.handle_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT));

    // The uppercase shortcut never opens a confirmation and clears selection.
    assert!(app.notices.confirming.is_empty());
    assert!(app.notices.marked.is_empty());
    assert!(app.notices.visual_anchor.is_none());
    assert_eq!(app.filtered_notices().len(), 1);
    assert_eq!(app.accounts[0].deferred_mutations, records);
    let persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(journal).unwrap()).unwrap();
    assert_eq!(persisted["entries"].as_array().unwrap().len(), 3);

    // Use the existing private acknowledgment store, also on the immediate path.
    let persisted_keys = NoticeAcknowledgments::for_test(ack).read().unwrap();
    for id in &dismissed {
        assert!(persisted_keys.contains(&super::notices::dismissed_notice_key(id)));
    }
}

#[test]
fn notices_reuse_searchable_help_without_intercepting_resolution_keys() {
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let mut app = super::App::new(&config, vec![worker]);
    app.show_startup_warnings = true;
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

    app.handle_key(key(KeyCode::Char('?')));
    assert!(app.notices.help);
    app.handle_key(key(KeyCode::Char('d')));
    // Key presses go to the reused palette, not notice actions.
    assert_eq!(app.notices.help_query, "d");
    assert!(
        crate::app::ranked_help_matches(crate::app::NOTICE_HELP_ENTRIES, &app.notices.help_query,)
            .iter()
            .any(|&index| crate::app::NOTICE_HELP_ENTRIES[index].key == "d")
    );
    assert!(
        crate::app::NOTICE_HELP_ENTRIES
            .iter()
            .any(|entry| entry.key == "D")
    );
    app.handle_key(key(KeyCode::Esc));
    assert!(!app.notices.help);
    assert!(app.show_startup_warnings);

    // Search edits are the shared footer's INSERT mode, not a separate badge.
    app.handle_key(key(KeyCode::Char('/')));
    assert!(app.notices.searching);
    app.handle_key(key(KeyCode::Char('B')));
    assert_eq!(app.notices.query, "B");
    app.handle_key(key(KeyCode::Enter));
    assert!(!app.notices.searching);
}

#[test]
fn notice_detail_delete_keeps_its_identity_when_new_notices_arrive() {
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let mut app = super::App::new(&config, vec![worker]);
    let mutation = |uid| DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId(format!("imap-uid:1:{uid}"))],
        kind: DeferredMutationKind::Move {
            destination: "[Gmail]/Trash".into(),
        },
        state: DeferredMutationState::NeedsReview,
    };
    app.accounts[0].deferred_mutations.push(mutation(4225));
    app.inspect_warnings();
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(key(KeyCode::Enter));
    let original_id = app.notices.detail.clone().unwrap();

    app.accounts[0].deferred_mutations.push(mutation(4226));
    assert!(
        app.filtered_notices()
            .iter()
            .any(|row| row.id == original_id)
    );
    app.handle_key(key(KeyCode::Char('?')));
    assert!(app.notices.help);
    app.handle_key(key(KeyCode::Esc));
    assert!(!app.notices.help);
    assert_eq!(app.notices.detail.as_deref(), Some(original_id.as_str()));
    app.handle_key(key(KeyCode::Char('d')));
    assert_eq!(app.notices.confirming.len(), 1);
    let selected = app.notices.confirming.first().unwrap();
    assert_eq!(selected, &original_id);
    app.handle_key(key(KeyCode::Char('n')));
    assert_eq!(app.accounts[0].deferred_mutations.len(), 2);

    // The immediate shortcut from the reader acts on the same original ID,
    // not the newer notice that has appeared above it.
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.notices.detail.as_deref(), Some(original_id.as_str()));
    app.handle_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT));
    assert!(app.notices.confirming.is_empty());
    assert!(app.notices.detail.is_none());
    assert!(
        app.filtered_notices()
            .iter()
            .all(|row| row.id != original_id)
    );
    assert_eq!(app.filtered_notices().len(), 1);
    assert_eq!(app.accounts[0].deferred_mutations.len(), 2);
}

#[test]
fn dismissed_notice_stays_hidden_across_acknowledgment_and_restart() {
    use crate::app::state::notice_ack::NoticeAcknowledgments;
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let config = crate::config::Config::single_maildir("Burner".into(), root.path().into());
    let ack = root.path().join("ack.json");
    let entry = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId("imap-uid:1:4225".into())],
        kind: DeferredMutationKind::Move {
            destination: "[Gmail]/Trash".into(),
        },
        state: DeferredMutationState::NeedsReview,
    };
    let create_app = || {
        let (tx, _rx) = sync_channel(8);
        let worker = WorkerHandle::spawn(
            0,
            Box::new(crate::backend::MaildirBackend::new(root.path().into())),
            None,
            None,
            tx,
        );
        let mut app = super::App::new(&config, vec![worker]);
        app.accounts[0].deferred_mutations.push(entry.clone());
        app.notice_ack_store = Some(NoticeAcknowledgments::for_test(ack.clone()));
        app
    };
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    let mut app = create_app();
    app.inspect_warnings();
    assert_eq!(app.filtered_notices().len(), 1);
    app.handle_key(key(KeyCode::Char('d')));
    assert_eq!(app.notices.confirming.len(), 1);
    app.handle_key(key(KeyCode::Char('n')));
    assert_eq!(app.filtered_notices().len(), 1);
    app.handle_key(key(KeyCode::Char('d')));
    app.handle_key(key(KeyCode::Char('y')));
    assert!(app.filtered_notices().is_empty());
    assert!(app.warning_banner_label().is_none());
    assert_eq!(app.accounts[0].deferred_mutations, vec![entry.clone()]);
    app.inspect_warnings();
    assert!(app.filtered_notices().is_empty());

    let mut restarted = create_app();
    restarted.acknowledged_warning_keys = NoticeAcknowledgments::for_test(ack).read().unwrap();
    restarted.inspect_warnings();
    assert!(restarted.filtered_notices().is_empty());
    assert_eq!(restarted.manual_review_count(), 1);
    assert_eq!(restarted.accounts[0].deferred_mutations, vec![entry]);
}

#[test]
fn notice_maintenance_bounds_long_running_metadata_without_acknowledging_new_warnings() {
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);

    // Exceed the old 2,048-key cap over a long session. No filesystem
    // writes in this stress loop; separate tests cover the on-disk limit.
    for index in 0..3000 {
        let warning = format!("transient configuration warning {index}");
        app.startup_warnings = vec![warning.clone()];
        app.inspect_warnings();
        assert!(app.visible_warnings().is_empty());
        assert_eq!(app.acknowledged_warning_keys.len(), 1);
        assert_eq!(app.notice_first_seen.len(), 1);

        app.startup_warnings = vec![format!("new uninspected warning {index}")];
        assert!(app.prune_stale_notice_metadata());
        assert!(app.acknowledged_warning_keys.is_empty());
        assert!(app.notice_first_seen.is_empty());
        assert_eq!(app.visible_warnings(), app.startup_warnings);
        assert!(!app.prune_stale_notice_metadata());
    }
}

#[test]
fn notice_maintenance_preserves_hidden_inflight_review_and_prunes_only_resolved_metadata() {
    use crate::app::state::notice_ack::NoticeAcknowledgments;
    use crate::cache::{DeferredMutation, DeferredMutationKind, DeferredMutationState, Writer};
    use crate::worker::WorkerHandle;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::sync::mpsc::sync_channel;

    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("mutations.json");
    let ack = root.path().join("ack.json");
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().into());
    let mut app = super::App::new(&config, vec![worker]);
    app.startup_warnings.clear();
    let entry = DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 1,
        ids: vec![MessageId("imap-uid:1:4225".into())],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::NeedsReview,
    };
    let writer = Writer::for_test_mutations(journal.clone());
    writer.save_mutations(std::slice::from_ref(&entry)).unwrap();
    app.accounts[0].cache_writer = Some(writer);
    app.accounts[0].deferred_mutations.push(entry.clone());
    app.notice_ack_store = Some(NoticeAcknowledgments::for_test(ack.clone()));
    app.startup_warnings.push("old warning".into());
    app.inspect_warnings();
    let review_id = app
        .filtered_notices()
        .into_iter()
        .find(|row| row.review.is_some())
        .unwrap()
        .id;
    let dismiss = super::notices::dismissed_notice_key(&review_id);
    app.notices.marked.insert(review_id.clone());
    app.handle_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT));

    app.startup_warnings.clear();
    app.accounts[0]
        .inflight_deferred_mutations
        .insert(42, entry.clone());
    assert!(app.prune_stale_notice_metadata());
    let (keys, seen) = NoticeAcknowledgments::for_test(ack.clone())
        .read_state()
        .unwrap();
    assert!(keys.contains(&dismiss));
    assert!(keys.contains(&review_id));
    assert!(seen.contains_key(&review_id));
    assert_eq!(keys.len(), 2);
    assert_eq!(seen.len(), 1);
    assert_eq!(app.accounts[0].deferred_mutations, vec![entry.clone()]);
    let persisted = std::fs::read(&journal).unwrap();

    app.accounts[0].inflight_deferred_mutations.clear();
    assert!(app.filtered_notices().is_empty());
    assert!(!app.prune_stale_notice_metadata());
    assert_eq!(std::fs::read(&journal).unwrap(), persisted);

    // Simulate a confirmed resolution. Maintenance itself must never touch
    // the durable mutation file, even when removing obsolete UI metadata.
    app.accounts[0].deferred_mutations.clear();
    assert!(app.prune_stale_notice_metadata());
    let (keys, seen) = NoticeAcknowledgments::for_test(ack).read_state().unwrap();
    assert!(keys.is_empty());
    assert!(seen.is_empty());
    assert_eq!(std::fs::read(&journal).unwrap(), persisted);
}
