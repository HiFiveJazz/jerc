use super::test_support::{bulk_seen_fixture, local_account_fixture};
use super::*;

#[test]
fn offline_flag_is_visible_and_quit_keeps_durable_intent() {
    use crate::cache;
    use crate::model::FlagColor;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let (root, mut app) = bulk_seen_fixture();
    let path = root.path().join("flags.json");
    let (store, _) = cache::FlagStore::open_path(path.clone());
    app.account_mut().unwrap().flag_store = Some(store);
    app.undo_checkpoint_path = None;
    app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
    assert!(app.flag_picker.is_some());
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
    let account = app.account().unwrap();
    assert_eq!(
        account
            .display_flag_colors(&account.messages[0])
            .flag_color(),
        Some(FlagColor::Orange)
    );
    assert_eq!(account.deferred_flags.len(), 1);
    assert!(account.pending_flag_colors.is_empty());
    assert_eq!(cache::FlagStore::open_path(path).1, account.deferred_flags);
    app.handle_command(crate::app::Command::Quit);
    assert!(app.should_quit);
}

#[test]
fn bulk_flag_and_clear_exit_visual_mode_after_local_acceptance() {
    use crate::model::FlagColor;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (root, mut app) = bulk_seen_fixture();
    let (store, _) = crate::cache::FlagStore::open_path(root.path().join("flags.json"));
    app.account_mut().unwrap().flag_store = Some(store);
    let marked = app.account().unwrap().messages[3].id.clone();
    for (key, expected) in [('r', Some(FlagColor::Red)), ('c', None)] {
        app.visual_anchor = Some(0);
        app.message_marked.insert(marked.clone());
        app.account_mut().unwrap().message_index = 2;
        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
        assert!(app.flag_picker.is_some());
        assert_eq!(app.visual_anchor, Some(0));
        app.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        assert!(app.flag_picker.is_none());
        assert!(app.visual_anchor.is_none());
        assert!(app.message_marked.is_empty());
        let account = app.account().unwrap();
        assert_eq!(account.message_index, 2);
        assert_eq!(account.deferred_flags.last().unwrap().ids.len(), 4);
        for message in &account.messages[..4] {
            assert_eq!(account.display_flag_colors(message).flag_color(), expected);
        }
        assert_eq!(
            account
                .display_flag_colors(&account.messages[4])
                .flag_color(),
            None
        );
    }
}

#[test]
fn bulk_flag_cancel_or_failed_save_preserves_selection() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (root, mut app) = bulk_seen_fixture();
    let path = root.path().join("flags.json");
    std::fs::write(&path, b"invalid journal").unwrap();
    let (store, _) = crate::cache::FlagStore::open_path(path);
    app.account_mut().unwrap().flag_store = Some(store);
    app.visual_anchor = Some(0);
    app.account_mut().unwrap().message_index = 2;
    let marked = app.account().unwrap().messages[3].id.clone();
    app.message_marked.insert(marked.clone());
    for key in [KeyCode::Esc, KeyCode::Char('r')] {
        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
        assert!(app.flag_picker.is_some());
        app.handle_key(KeyEvent::new(key, KeyModifiers::NONE));
        assert!(app.flag_picker.is_none());
        assert_eq!(app.visual_anchor, Some(0));
        assert!(app.message_marked.contains(&marked));
        assert_eq!(app.account().unwrap().message_index, 2);
        assert!(app.account().unwrap().deferred_flags.is_empty());
    }
    assert!(app.status.is_error);
}

#[test]
fn pending_flag_display_is_generation_scoped_and_not_persisted() {
    use super::flag_colors::PendingFlagColor;
    use crate::model::FlagColor;
    let (_root, mut app) = bulk_seen_fixture();
    let account = app.account_mut().unwrap();
    let id = account.messages[0].id.clone();
    account.messages[0]
        .flags
        .set_flag_color(Some(FlagColor::Red));
    account.pending_flag_colors.push(PendingFlagColor {
        request_id: 101,
        mailbox: "INBOX".into(),
        identity: CacheIdentity::Imap(100),
        ids: vec![id.clone()],
        color: Some(FlagColor::Blue),
    });
    assert_eq!(
        account
            .display_flag_colors(&account.messages[0])
            .flag_color(),
        Some(FlagColor::Blue)
    );
    assert_eq!(account.messages[0].flags.flag_color(), Some(FlagColor::Red));
    account.pending_flag_colors.push(PendingFlagColor {
        request_id: 102,
        mailbox: "INBOX".into(),
        identity: CacheIdentity::Imap(100),
        ids: vec![id.clone()],
        color: None,
    });
    assert_eq!(
        account
            .display_flag_colors(&account.messages[0])
            .flag_color(),
        None
    );
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(101));
    assert_eq!(
        account
            .display_flag_colors(&account.messages[0])
            .flag_color(),
        Some(FlagColor::Red)
    );
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(100));
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id: 101,
        kind: crate::worker::WorkerEventKind::FlagColorChanged {
            mailbox: "INBOX".into(),
            identity: CacheIdentity::Imap(100),
            ids: vec![id],
            requested: 1,
            color: Some(FlagColor::Blue),
            error: None,
        },
    });
    let account = app.account_mut().unwrap();
    assert_eq!(
        account.messages[0].flags.flag_color(),
        Some(FlagColor::Blue)
    );
    assert_eq!(
        account
            .display_flag_colors(&account.messages[0])
            .flag_color(),
        None
    );
    assert_eq!(account.pending_flag_colors.len(), 1);
    // The second write fails; the optimistic clear must revert to the first
    // acknowledged color, without losing the server-confirmed result.
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id: 102,
        kind: crate::worker::WorkerEventKind::FlagColorChanged {
            mailbox: "INBOX".into(),
            identity: CacheIdentity::Imap(100),
            ids: vec![],
            requested: 1,
            color: None,
            error: Some("server rejected flag update".into()),
        },
    });
    let account = app.account().unwrap();
    assert_eq!(
        account
            .display_flag_colors(&account.messages[0])
            .flag_color(),
        Some(FlagColor::Blue)
    );
    assert!(account.pending_flag_colors.is_empty());
}

#[test]
fn bulk_seen_visual_marks_mixed_selection_read_then_all_read_selection_unread() {
    let (_root, mut app) = bulk_seen_fixture();
    app.visual_anchor = Some(0);
    app.account_mut().unwrap().message_index = 2;
    app.handle_command(crate::app::Command::ToggleSeen);
    let account = app.account().unwrap();
    assert_eq!(
        account
            .messages
            .iter()
            .map(|m| m.unread())
            .collect::<Vec<_>>(),
        vec![false, false, false, true, false]
    );
    assert_eq!(account.mailboxes[0].unread, 1);
    assert_eq!(account.deferred_seen.len(), 2); // Already-read row needs no write.
    assert!(account.pending_seen.is_empty()); // Offline generation is unverified.
    assert!(app.visual_anchor.is_none());

    app.visual_anchor = Some(0);
    app.handle_command(crate::app::Command::ToggleSeen);
    let account = app.account().unwrap();
    assert_eq!(
        account
            .messages
            .iter()
            .map(|m| m.unread())
            .collect::<Vec<_>>(),
        vec![true, true, true, true, false]
    );
    assert_eq!(account.mailboxes[0].unread, 4);
    assert_eq!(account.deferred_seen.len(), 3);
    assert!(account.deferred_seen.iter().all(|entry| !entry.seen));
}

#[test]
fn bulk_seen_marks_and_visual_range_are_unioned_without_touching_other_rows() {
    let (_root, mut app) = bulk_seen_fixture();
    app.message_marked
        .insert(MessageId("imap-uid:100:1".into()));
    app.message_marked
        .insert(MessageId("imap-uid:100:4".into()));
    app.account_mut().unwrap().message_index = 4; // Unmarked cursor is not selected.
    app.handle_command(crate::app::Command::ToggleSeen);
    let account = app.account().unwrap();
    assert_eq!(
        account
            .messages
            .iter()
            .map(|m| m.unread())
            .collect::<Vec<_>>(),
        vec![false, false, true, false, false]
    );
    assert_eq!(account.deferred_seen.len(), 2);
    assert!(app.message_marked.is_empty());

    app.message_marked
        .insert(MessageId("imap-uid:100:1".into()));
    app.message_marked
        .insert(MessageId("imap-uid:100:2".into()));
    app.visual_anchor = Some(1);
    app.account_mut().unwrap().message_index = 2;
    app.handle_command(crate::app::Command::ToggleSeen);
    let account = app.account().unwrap();
    assert!(account.messages.iter().all(|message| !message.unread()));
    assert_eq!(account.deferred_seen.len(), 3);
    assert_eq!(account.mailboxes[0].unread, 0);
    assert!(app.message_marked.is_empty());
    assert!(app.visual_anchor.is_none());
}

#[test]
fn seen_single_reader_does_not_modify_background_marks() {
    let (_root, mut app) = bulk_seen_fixture();
    app.message_marked
        .insert(MessageId("imap-uid:100:4".into()));
    app.message_open = true;
    app.account_mut().unwrap().message_index = 0;
    app.handle_command(crate::app::Command::ToggleSeen);
    let account = app.account().unwrap();
    assert!(!account.messages[0].unread());
    assert!(account.messages[3].unread());
    assert_eq!(account.deferred_seen.len(), 1);
    assert_eq!(app.message_marked.len(), 1);
}

#[test]
fn bulk_seen_queue_limit_keeps_only_failed_messages_selected() {
    let (_root, mut app) = bulk_seen_fixture();
    let account = app.account_mut().unwrap();
    for index in 0..crate::cache::MAX_DEFERRED_SEEN - 1 {
        account.deferred_seen.push(crate::cache::DeferredSeen {
            mailbox: "Other".into(),
            validity: 101,
            id: MessageId(format!("imap-uid:101:{}", index + 1)),
            seen: true,
        });
    }
    account.message_index = 2;
    app.visual_anchor = Some(0);
    app.handle_command(crate::app::Command::ToggleSeen);
    let account = app.account().unwrap();
    assert!(!account.messages[0].unread());
    assert!(account.messages[2].unread());
    assert_eq!(account.deferred_seen.len(), crate::cache::MAX_DEFERRED_SEEN);
    assert!(app.status.is_error);
    assert!(app.visual_anchor.is_none());
    assert_eq!(app.message_marked.len(), 1);
    assert!(
        app.message_marked
            .contains(&MessageId("imap-uid:100:3".into()))
    );
}

#[test]
fn seen_transition_is_idempotent_and_does_not_guess_unknown_counts() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let id = MessageId("seen-transition".into());
    let raw = b"From: Example <a@example.net>\r\nSubject: Test\r\n\r\nbody";
    account.messages.push(
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap(),
    );
    account.current_mailbox = Some("INBOX".into());
    let mut folder = crate::model::Mailbox::new("INBOX", crate::model::MailboxRole::Inbox);
    folder.unread = 1;
    folder.total = 1;
    folder.counts_known = true;
    account.mailboxes = vec![folder];

    account.apply_seen_flag(&id, true);
    assert!(!account.messages[0].unread());
    assert_eq!(account.mailboxes[0].unread, 0);
    account.apply_seen_flag(&id, true); // Server ACK must not double-decrement.
    assert_eq!(account.mailboxes[0].unread, 0);
    account.apply_seen_flag(&id, false);
    assert!(account.messages[0].unread());
    assert_eq!(account.mailboxes[0].unread, 1);

    account.mailboxes[0].counts_known = false;
    account.apply_seen_flag(&id, true);
    assert!(!account.messages[0].unread());
    assert_eq!(account.mailboxes[0].unread, 1); // Next STATUS owns reconciliation.
}

#[test]
fn seen_ack_after_mailbox_switch_commits_original_journal_only() {
    use crate::worker::{WorkerEvent, WorkerEventKind};
    let (_root, mut app) = local_account_fixture();
    let entry = crate::cache::DeferredSeen {
        mailbox: "INBOX".into(),
        validity: 10,
        id: MessageId("imap-uid:10:5".into()),
        seen: true,
    };
    let account = app.account_mut().unwrap();
    account.deferred_seen.push(entry.clone());
    account.inflight_deferred_seen.insert(1234, entry.clone());
    // Switching mailboxes clears per-view pending state, but the ACK is still
    // for the original message. Never apply it to the new mailbox's UIDs.
    account.current_mailbox = Some("Sent".into());
    account.pending_seen.clear();
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 1234,
        kind: WorkerEventKind::SeenChanged {
            id: entry.id,
            seen: true,
        },
    });
    assert!(app.account().unwrap().deferred_seen.is_empty());
    assert!(app.account().unwrap().inflight_deferred_seen.is_empty());
}

#[test]
fn deferred_offline_delete_hides_only_original_uid_generation() {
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
    let account = app.account_mut().unwrap();
    let raw = b"From: User <a@example.org>\r\nSubject: Offline\r\n\r\nHello";
    let id_old = MessageId("imap-uid:81:3".into());
    let id_new = MessageId("imap-uid:82:3".into());
    account.current_mailbox = Some("INBOX".into());
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(81));
    account.messages = vec![
        crate::mail::parse_summary(id_old.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap(),
        crate::mail::parse_summary(id_new.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap(),
    ];
    account.deferred_mutations.push(DeferredMutation {
        mailbox: "INBOX".into(),
        validity: 81,
        ids: vec![id_old.clone()],
        kind: DeferredMutationKind::Delete,
        state: DeferredMutationState::Queued,
    });
    account.overlay_deferred_mutations();
    assert_eq!(account.messages.len(), 1);
    assert_eq!(account.messages[0].id, id_new);
    // On a new UIDVALIDITY the pending old UID must not hide new-generation mail.
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(82));
    account.overlay_deferred_mutations();
    assert_eq!(account.messages.len(), 1);
}

#[test]
fn mail_undo_restores_mixed_seen_selection_in_one_action() {
    let (_root, mut app) = bulk_seen_fixture();
    app.visual_anchor = Some(0);
    app.account_mut().unwrap().message_index = 2;
    app.handle_command(super::Command::ToggleSeen);
    app.handle_command(super::Command::UndoMail);
    let account = app.account().unwrap();
    assert_eq!(
        account
            .messages
            .iter()
            .map(|m| m.unread())
            .collect::<Vec<_>>(),
        vec![true, false, true, true, false]
    );
    assert_eq!(account.mailboxes[0].unread, 3);
    assert!(account.deferred_seen.iter().all(|entry| !entry.seen));
    assert!(account.mail_undo.is_empty());
}

#[test]
fn mail_undo_cancels_whole_pending_permanent_delete_before_submission() {
    let (_root, mut app) = bulk_seen_fixture();
    app.account_mut().unwrap().unverified_mailboxes.clear();
    let ids = app
        .account()
        .unwrap()
        .messages
        .iter()
        .take(3)
        .map(|m| m.id.clone())
        .collect();
    app.start_mutation("INBOX".into(), ids, super::MutationKind::Delete);
    assert!(app.mail_undo_deadline().is_some());
    assert_eq!(app.account().unwrap().messages.len(), 5);
    let account = app.account().unwrap();
    assert_eq!(account.visible_message_indices(), vec![3, 4]);
    assert_eq!(account.message_index, 3);
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 1);
    assert!(!app.status.text.contains("10s"));
    assert!(!app.status.text.contains("u:"));
    assert!(account.pending_mutation_labels.is_empty());
    assert!(account.deferred_mutations.is_empty());
    app.handle_command(super::Command::UndoMail);
    assert!(app.mail_undo_deadline().is_none());
    assert!(
        !app.commit_due_mail_actions(
            std::time::Instant::now() + std::time::Duration::from_secs(11)
        )
    );
    let account = app.account().unwrap();
    assert_eq!(account.messages.len(), 5);
    assert_eq!(account.visible_message_indices(), vec![0, 1, 2, 3, 4]);
    assert_eq!(account.message_index, 0);
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 3);
}

#[test]
fn mail_undo_hides_all_rows_without_leaving_a_selectable_message() {
    let (root, mut app) = bulk_seen_fixture();
    app.account_mut().unwrap().cache_writer = Some(crate::cache::Writer::for_test_mutations(
        root.path().join("mutations.json"),
    ));
    let ids = app
        .account()
        .unwrap()
        .messages
        .iter()
        .map(|m| m.id.clone())
        .collect();
    app.start_mutation("INBOX".into(), ids, super::MutationKind::Delete);
    assert!(!app.status.is_error, "{}", app.status.text);
    assert!(app.mail_undo_deadline().is_some());
    assert!(app.account().unwrap().visible_message_indices().is_empty());
    assert!(app.account().unwrap().selected_message().is_none());
    assert!(app.selected_message_ids().is_empty());
    app.handle_command(super::Command::UndoMail);
    assert_eq!(app.account().unwrap().visible_message_indices().len(), 5);
    assert!(app.account().unwrap().selected_message().is_some());
}

#[test]
fn mail_undo_commits_hidden_rows_and_counts_only_once() {
    let (root, mut app) = bulk_seen_fixture();
    app.account_mut().unwrap().cache_writer = Some(crate::cache::Writer::for_test_mutations(
        root.path().join("mutations.json"),
    ));
    let ids = app
        .account()
        .unwrap()
        .messages
        .iter()
        .take(2)
        .map(|m| m.id.clone())
        .collect();
    app.start_mutation("INBOX".into(), ids, super::MutationKind::Delete);
    assert!(!app.status.is_error, "{}", app.status.text);
    assert!(app.mail_undo_deadline().is_some());
    let account = app.account().unwrap();
    let selected = account.selected_message().unwrap().id.clone();
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 2);
    assert_eq!(account.mailboxes[0].unread, 3);
    let due = app.mail_undo_deadline().unwrap();
    assert!(app.commit_due_mail_actions(due));
    let account = app.account().unwrap();
    assert!(!app.status.is_error, "{}", app.status.text);
    assert_eq!(account.messages.len(), 3);
    assert_eq!(account.mailboxes[0].unread, 2);
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 2);
    assert_eq!(account.selected_message().unwrap().id, selected);
    assert_eq!(account.deferred_mutations.len(), 1);
}

#[test]
fn mail_undo_refuses_stale_generation_at_commit() {
    let (_root, mut app) = bulk_seen_fixture();
    app.account_mut().unwrap().unverified_mailboxes.clear();
    let id = app.account().unwrap().messages[0].id.clone();
    app.start_mutation("INBOX".into(), vec![id], super::MutationKind::Delete);
    app.account_mut()
        .unwrap()
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(101));
    let due = app.mail_undo_deadline().unwrap();
    assert!(app.commit_due_mail_actions(due));
    assert!(app.status.is_error);
    assert!(app.account().unwrap().deferred_mutations.is_empty());
    assert!(app.account().unwrap().pending_mutation_labels.is_empty());
    assert_eq!(app.account().unwrap().messages.len(), 5);
}

#[test]
fn mail_undo_checkpoints_pending_action_on_quit_and_restores_it() {
    let (root, mut app) = bulk_seen_fixture();
    app.undo_checkpoint_path = Some(root.path().join("undo.json"));
    app.account_mut().unwrap().unverified_mailboxes.clear();
    let id = app.account().unwrap().messages[0].id.clone();
    app.start_mutation("INBOX".into(), vec![id], super::MutationKind::Delete);
    app.handle_command(super::Command::Quit);
    assert!(app.should_quit);
    assert!(root.path().join("undo.json").is_file());
    app.accounts[0].mail_undo.clear();
    app.restore_undo_checkpoint();
    assert!(app.has_waiting_mail_actions());
    assert!(!root.path().join("undo.json").exists());
    app.handle_command(super::Command::UndoMail);
    assert!(!app.has_waiting_mail_actions());
    assert_eq!(app.accounts[0].visible_message_indices().len(), 5);
}

#[test]
fn mail_redo_reapplies_only_originally_changed_seen_flags() {
    let (_root, mut app) = bulk_seen_fixture();
    app.visual_anchor = Some(0);
    app.account_mut().unwrap().message_index = 2;
    app.handle_command(super::Command::ToggleSeen);
    app.handle_command(super::Command::UndoMail);
    app.handle_command(super::Command::RedoMail);
    assert_eq!(
        app.account()
            .unwrap()
            .messages
            .iter()
            .map(|m| m.unread())
            .collect::<Vec<_>>(),
        vec![false, false, false, true, false]
    );
    app.handle_command(super::Command::UndoMail);
    assert_eq!(
        app.account()
            .unwrap()
            .messages
            .iter()
            .map(|m| m.unread())
            .collect::<Vec<_>>(),
        vec![true, false, true, true, false]
    );
}

#[test]
fn mail_undo_restores_cancelled_offline_rows_without_network_refresh() {
    let (root, mut app) = bulk_seen_fixture();
    app.account_mut().unwrap().cache_writer = Some(crate::cache::Writer::for_test_mutations(
        root.path().join("mutations.json"),
    ));
    let original = app.account().unwrap().messages.clone();
    let ids = original.iter().take(2).map(|m| m.id.clone()).collect();
    app.start_mutation("INBOX".into(), ids, super::MutationKind::Delete);
    let due = app.mail_undo_deadline().unwrap();
    assert!(app.commit_due_mail_actions(due));
    assert_eq!(app.account().unwrap().messages.len(), 3);
    app.handle_command(super::Command::UndoMail);
    let account = app.account().unwrap();
    assert_eq!(account.messages, original);
    assert_eq!(account.mailboxes[0].unread, 3);
    assert_eq!(account.mailboxes[0].total, 5);
    assert!(account.deferred_mutations.is_empty());
    assert!(account.page_request_id.is_none());
    app.handle_command(super::Command::RedoMail);
    assert_eq!(app.account().unwrap().visible_message_indices().len(), 3);
}

#[test]
fn staged_mailbox_counts_survive_page_eviction_and_offline_undo() {
    let (root, mut app) = bulk_seen_fixture();
    app.account_mut().unwrap().cache_writer = Some(crate::cache::Writer::for_test_mutations(
        root.path().join("mutations.json"),
    ));
    let id = app.account().unwrap().messages[0].id.clone();
    app.start_mutation(
        "INBOX".into(),
        vec![id.clone()],
        super::MutationKind::Delete,
    );
    let account = app.account_mut().unwrap();
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 2);
    account.messages.retain(|message| message.id != id);
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 2);
    let due = app.mail_undo_deadline().unwrap();
    assert!(app.commit_due_mail_actions(due));
    assert_eq!(app.account().unwrap().mailboxes[0].unread, 2);
    app.handle_command(super::Command::UndoMail);
    let account = app.account().unwrap();
    assert_eq!(account.mailboxes[0].unread, 3);
    assert_eq!(account.mailboxes[0].total, 5);
    assert!(account.messages.iter().any(|message| message.id == id));
}

#[test]
fn waiting_mail_projection_reuses_ids_and_respects_generation_changes() {
    let (_root, mut app) = bulk_seen_fixture();
    app.account_mut().unwrap().unverified_mailboxes.clear();
    let id = app.account().unwrap().messages[0].id.clone();
    app.start_mutation(
        "INBOX".into(),
        vec![id.clone()],
        super::MutationKind::Delete,
    );
    let account = app.account_mut().unwrap();
    let hidden = account.hidden_mail_ids();
    assert!(hidden.contains(&id));
    assert!(std::sync::Arc::ptr_eq(&hidden, &account.hidden_mail_ids()));
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 2);
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(101));
    assert!(account.hidden_mail_ids().is_empty());
    assert_eq!(account.displayed_mailbox_unread(&account.mailboxes[0]), 3);
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(100));
    assert!(account.hidden_mail_ids().contains(&id));
    app.handle_command(super::Command::UndoMail);
    assert!(app.account().unwrap().hidden_mail_ids().is_empty());
}
