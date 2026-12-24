use super::{
    ComposeField, ComposeMode, Composer, Focus, PendingDraft, ReaderPosition, ReaderSelection,
    ReaderWordMotion, SMOOTH_SCROLL_ROWS, SendPreviewMode, bounded_index, inner_text_object_range,
    message_view_offset, offset_index, preview_neighbor_positions, preview_travel_positions,
    reader_image_target_size, reader_scroll_for_visual_cursor, reader_selection_text,
    reader_word_target, reply_attribution, url_at_cursor,
};
use crate::contacts::{ContactEdit, ContactsModal};
use crate::model::{CacheIdentity, MessageFlags, MessageId, MessageSummary};
use ratatui::layout::Size;
use ratatui::widgets::BorderType;
use std::path::PathBuf;

#[test]
fn asynchronous_contacts_save_drains_latest_snapshot_on_exit() {
    let root = tempfile::tempdir().unwrap();
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.contacts = crate::contacts::ContactBook::default();
    app.contacts_path = root.path().join("contacts.json");
    app.contacts_writable = true;
    app.contacts
        .upsert("First", "first@example.org", false)
        .unwrap();
    app.mark_contacts_dirty();
    app.contacts_save_due = Some(std::time::Instant::now());
    app.flush_contacts(false);
    assert!(app.contacts_save_task.is_some());
    app.contacts
        .upsert("Second", "second@example.org", true)
        .unwrap();
    app.mark_contacts_dirty();
    app.flush_contacts(true);
    assert!(app.contacts_save_task.is_none());
    assert!(!app.contacts_dirty);
    assert_eq!(
        crate::contacts::ContactBook::load(&app.contacts_path)
            .unwrap()
            .entries,
        app.contacts.entries
    );
}

#[test]
fn failed_background_contact_save_is_retried_without_losing_edits() {
    let root = tempfile::tempdir().unwrap();
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.contacts = crate::contacts::ContactBook::default();
    app.contacts_writable = true;
    let blocked = root.path().join("blocked");
    std::fs::write(&blocked, "not a directory").unwrap();
    app.contacts_path = blocked.join("contacts.json");
    app.contacts
        .upsert("First", "first@example.org", false)
        .unwrap();
    app.mark_contacts_dirty();
    app.contacts_save_due = Some(std::time::Instant::now());
    app.flush_contacts(false);
    assert!(app.contacts_save_task.is_some());
    app.flush_contacts(true);
    assert!(app.contacts_dirty);
    assert!(app.contacts_save_task.is_none());
    app.contacts_path = root.path().join("contacts.json");
    app.flush_contacts(true);
    assert!(!app.contacts_dirty);
    assert_eq!(
        crate::contacts::ContactBook::load(&app.contacts_path)
            .unwrap()
            .entries,
        app.contacts.entries
    );
}

#[test]
fn incoming_pages_do_not_relearn_previous_headers_or_churn_aliases() {
    use crate::model::{Mailbox, MailboxRole, MessagePage};
    use crate::worker::{WorkerEvent, WorkerEventKind};
    let (_root, mut app) = local_account_fixture();
    app.contacts = crate::contacts::ContactBook::default();
    app.contacts_writable = true;
    app.contacts_learn_inbox = true;
    app.preview_split = false;
    app.account_mut().unwrap().mailboxes = vec![Mailbox::new("INBOX", MailboxRole::Inbox)];
    let apply_page = |app: &mut super::App, request, offset, sender: &str| {
        let raw = format!("From: {sender}\r\nSubject: Test\r\n\r\nBody");
        let mut flags = MessageFlags::empty();
        flags.set(MessageFlags::SEEN, true);
        let message = crate::mail::parse_summary(
            MessageId(format!("imap-uid:41:{}", offset + 1)),
            raw.as_bytes(),
            raw.len() as u64,
            flags,
        )
        .unwrap();
        app.account_mut().unwrap().page_request_id = Some(request);
        app.handle_worker_event(WorkerEvent {
            account: 0,
            request_id: request,
            kind: WorkerEventKind::MailboxOpened {
                name: "INBOX".into(),
                page: MessagePage {
                    messages: vec![message],
                    offset,
                    next_offset: offset + 1,
                    has_more: true,
                },
                identity: Some(CacheIdentity::Imap(41)),
                uid_next: None,
                elapsed_micros: 0,
            },
        });
    };
    apply_page(&mut app, 100, 0, "First <first@example.org>");
    assert!(app.contacts_dirty);
    app.contacts_dirty = false;
    app.contacts_save_due = None;
    apply_page(&mut app, 101, 1, "Alias <first@example.org>");
    assert!(!app.contacts_dirty);
    assert_eq!(app.contacts.entries[0].name, "First");
    // Removing a learned contact must not cause an unrelated page to relearn
    // the old header. Only the incoming sender is eligible here.
    app.contacts.entries.clear();
    apply_page(&mut app, 102, 2, "New <new@example.org>");
    assert!(app.contacts_dirty);
    assert!(app.contacts.find("first@example.org").is_none());
    assert!(app.contacts.find("new@example.org").is_some());
}

#[test]
fn quit_is_immediate_without_outstanding_writes() {
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.handle_command(super::Command::Quit);
    assert!(app.should_quit);
}

#[test]
fn quit_does_not_interrupt_pending_smtp_send() {
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.pending_send = Some((0, 123));
    app.handle_command(super::Command::Quit);
    assert!(!app.should_quit);
    assert!(app.status.text.contains("sending"));
    app.pending_send = None;
    app.handle_command(super::Command::Quit);
    assert!(app.should_quit);
}

#[test]
fn quit_does_not_interrupt_tracked_mailbox_mutation() {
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
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    app.accounts[0]
        .pending_mutation_labels
        .insert(42, "deleted");
    app.handle_command(super::Command::Quit);
    assert!(!app.should_quit);
    assert!(app.status.text.contains("mailbox change"));
    app.accounts[0].pending_mutation_labels.remove(&42);
    app.handle_command(super::Command::Quit);
    assert!(app.should_quit);
}

#[test]
fn quoted_diff_mode_toggles_without_changing_the_message() {
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    assert!(!app.quoted_diff_highlighting);
    app.handle_command(super::Command::ToggleQuotedDiff);
    assert!(app.quoted_diff_highlighting);
    app.handle_command(super::Command::ToggleQuotedDiff);
    assert!(!app.quoted_diff_highlighting);
}

#[test]
fn compose_shift_c_toggles_diff_mode_without_editing_text_or_insert_key() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.body = "> old text".into();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Normal;
    app.composer = Some(composer);
    let shift_c = KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT);
    app.handle_composer_key(shift_c);
    assert!(app.quoted_diff_highlighting);
    assert_eq!(app.composer.as_ref().unwrap().body, "> old text");
    app.handle_composer_key(shift_c);
    assert!(!app.quoted_diff_highlighting);
    app.composer.as_mut().unwrap().mode = ComposeMode::Insert;
    app.composer.as_mut().unwrap().cursor = 0;
    app.handle_composer_key(shift_c);
    assert!(!app.quoted_diff_highlighting);
    assert!(app.composer.as_ref().unwrap().body.starts_with('C'));
}

#[test]
fn unverified_cached_mail_is_navigable_and_readable_but_not_server_mutable() {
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
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let raw = b"From: Example <example@example.org>\r\nSubject: Already deleted\r\n\r\nold";
    let message = crate::mail::parse_summary(
        MessageId("old-uid".into()),
        raw,
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.unverified_mailboxes.insert("INBOX".into());
    assert!(account.cached_mailbox_unverified());
    assert_eq!(account.visible_message_indices(), vec![0]);
    assert_eq!(
        account.selected_message().unwrap().subject,
        "Already deleted"
    );
    app.open_selection();
    assert!(app.message_open, "Enter must not wait for IMAP SELECT");
    assert!(app.account().unwrap().pending_seen.is_empty());
    // An offline header is provisional, not proof it still exists remotely.
    app.start_mutation(
        "INBOX".into(),
        vec![MessageId("old-uid".into())],
        super::MutationKind::Delete,
    );
    assert!(app.status.is_error);
    assert!(app.account().unwrap().pending_mutation_labels.is_empty());
}

#[test]
fn attachment_picker_is_not_blocked_by_cached_mailbox_verification() {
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
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let raw = b"From: Sender <sender@example.org>\r\nSubject: With files\r\n\r\nbody";
    let id = MessageId("cached-uid".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.unverified_mailboxes.insert("INBOX".into());
    assert!(account.cached_mailbox_unverified());
    app.open_attachment_picker();
    assert_eq!(app.attachment_pending.as_ref(), Some(&id));
    let request_id = app
        .attachment_pending_request_id
        .expect("queued MIME check");
    assert!(!app.status.text.contains("requires server verification"));
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id,
        kind: crate::worker::WorkerEventKind::AttachmentsLoaded {
            mailbox: "INBOX".into(),
            id,
            attachments: vec![crate::model::OutgoingAttachment {
                filename: "readme.txt".into(),
                content_type: "text/plain".into(),
                data: b"contents".to_vec(),
            }],
        },
    });
    assert!(app.attachment_picker_visible);
    assert_eq!(app.attachment_files[0].filename, "readme.txt");
}

#[test]
fn ctrl_a_does_not_open_attachment_browser_for_known_empty_mime() {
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
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let raw = b"From: Sender <sender@example.org>\r\nSubject: No files\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello";
    let id = MessageId("empty-attachment-test".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let body = crate::mail::parse_body(id.clone(), raw).unwrap();
    assert_eq!(body.attachment_count, 0);
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.bodies.insert(id.clone(), body);
    account.unverified_mailboxes.remove("INBOX");
    app.open_attachment_picker();
    assert!(!app.attachment_picker_visible);
    assert!(app.attachment_pending.is_none());
    assert_eq!(app.status.text, "no attachments to preview");

    // If the MIME body is not cached, the worker checks it without
    // opening a blank popup. An empty result leaves the reader visible.
    app.account_mut().unwrap().bodies.clear();
    app.open_attachment_picker();
    assert!(!app.attachment_picker_visible);
    let request_id = app
        .attachment_pending_request_id
        .expect("attachment check queued");
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id,
        kind: crate::worker::WorkerEventKind::AttachmentsLoaded {
            mailbox: "INBOX".into(),
            id,
            attachments: Vec::new(),
        },
    });
    assert!(!app.attachment_picker_visible);
    assert!(app.attachment_pending.is_none());
    assert_eq!(app.status.text, "no attachments to preview");
}

#[test]
fn shared_cut_writes_clipboard_and_keeps_register_on_clipboard_failure() {
    let mut register = None;
    let mut clipboard_text = String::new();
    let status = super::record_cut_with(&mut register, "😊text".into(), false, |text| {
        clipboard_text = text.to_owned();
        Ok(())
    });
    assert!(status.is_some());
    assert_eq!(clipboard_text, "😊text");
    assert_eq!(register.as_ref().unwrap().text, "😊text");

    let status = super::record_cut_with(&mut register, "other".into(), true, |_text| {
        Err(std::io::Error::other("clipboard unavailable"))
    });
    assert!(status.is_some());
    assert_eq!(register.as_ref().unwrap().text, "other");
    assert!(register.as_ref().unwrap().linewise);

    let mut clipboard_called = false;
    assert!(
        super::record_cut_with(&mut register, String::new(), false, |_text| {
            clipboard_called = true;
            Ok(())
        })
        .is_none()
    );
    assert!(!clipboard_called);
    assert_eq!(register.as_ref().unwrap().text, "other");
}

#[test]
fn shared_yank_updates_clipboard_and_keeps_internal_register_on_failure() {
    use super::YankRegister;
    let mut register = None;
    let mut clipboard_text = String::new();
    let status = super::record_yank_with(
        &mut register,
        YankRegister {
            text: "message 😊\n".into(),
            linewise: true,
        },
        |text| {
            clipboard_text = text.to_owned();
            Ok(())
        },
    )
    .unwrap();
    assert!(status.text.contains("system clipboard"));
    assert_eq!(clipboard_text, "message 😊\n");
    assert_eq!(register.as_ref().unwrap().text, clipboard_text);
    assert!(register.as_ref().unwrap().linewise);

    let status = super::record_yank_with(
        &mut register,
        YankRegister {
            text: "other".into(),
            linewise: false,
        },
        |_| Err(std::io::Error::other("unavailable")),
    )
    .unwrap();
    assert!(status.text.contains("internal register"));
    assert_eq!(register.as_ref().unwrap().text, "other");
    assert!(!register.as_ref().unwrap().linewise);

    let mut called = false;
    assert!(
        super::record_yank_with(
            &mut register,
            YankRegister {
                text: String::new(),
                linewise: true
            },
            |_| {
                called = true;
                Ok(())
            },
        )
        .is_none()
    );
    assert!(!called);
    assert_eq!(register.as_ref().unwrap().text, "other");
}

#[test]
fn compose_normal_x_cuts_to_register_in_every_header_and_body() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);

    for field in [
        ComposeField::To,
        ComposeField::Cc,
        ComposeField::Bcc,
        ComposeField::Subject,
        ComposeField::Body,
    ] {
        let mut composer = Composer::new();
        composer.switch_field(field);
        *composer.field_mut() = "a😊bc".into();
        composer.mode = ComposeMode::Normal;
        composer.cursor = 1;
        app.composer = Some(composer);
        app.yank_register = None;

        // Counted x uses Unicode character offsets, not UTF-8 bytes.
        app.handle_composer_key(key('2'));
        app.handle_composer_key(key('x'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "ac",
            "{field:?}"
        );
        assert_eq!(app.yank_register.as_ref().unwrap().text, "😊b", "{field:?}");
        assert!(!app.yank_register.as_ref().unwrap().linewise);

        app.handle_composer_key(key('u'));
        assert_eq!(app.composer.as_ref().unwrap().field_value(), "a😊bc");
        app.composer.as_mut().unwrap().cursor = 1;
        app.handle_composer_key(key('x'));
        assert_eq!(app.yank_register.as_ref().unwrap().text, "😊");
        app.handle_composer_key(key('P'));
        assert_eq!(app.composer.as_ref().unwrap().field_value(), "a😊bc");

        // Reaching end of a field must not erase the previous register.
        let len = app.composer.as_ref().unwrap().char_count();
        app.composer.as_mut().unwrap().cursor = len;
        app.handle_composer_key(key('x'));
        assert_eq!(app.yank_register.as_ref().unwrap().text, "😊");
    }
}

#[test]
fn compose_visual_x_cuts_selected_unicode_in_every_field_and_can_undo() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);

    for field in [
        ComposeField::To,
        ComposeField::Cc,
        ComposeField::Bcc,
        ComposeField::Subject,
        ComposeField::Body,
    ] {
        let mut composer = Composer::new();
        composer.switch_field(field);
        *composer.field_mut() = "a😊bc".into();
        composer.mode = ComposeMode::Normal;
        composer.cursor = 1;
        app.composer = Some(composer);
        app.yank_register = None;

        app.handle_composer_key(key('v'));
        app.handle_composer_key(key('l'));
        app.handle_composer_key(key('x'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "ac",
            "{field:?}"
        );
        assert_eq!(app.yank_register.as_ref().unwrap().text, "😊b", "{field:?}");
        assert_eq!(app.composer.as_ref().unwrap().mode, ComposeMode::Normal);
        app.handle_composer_key(key('u'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "a😊bc",
            "{field:?}"
        );
    }
}

#[test]
fn compose_linewise_visual_x_preserves_register_type_and_normal_delete_does_not_yank() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Normal;
    composer.body = "first 😊\nsecond".into();
    composer.cursor = 0;
    app.composer = Some(composer);

    app.handle_composer_key(key('V'));
    app.handle_composer_key(key('x'));
    assert_eq!(app.yank_register.as_ref().unwrap().text, "first 😊\n");
    assert!(app.yank_register.as_ref().unwrap().linewise);
    assert_eq!(app.composer.as_ref().unwrap().body, "second");
    app.handle_composer_key(key('u'));
    assert_eq!(app.composer.as_ref().unwrap().body, "first 😊\nsecond");

    app.composer.as_mut().unwrap().cursor = 0;
    app.handle_composer_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(app.composer.as_ref().unwrap().body, "irst 😊\nsecond");
    assert_eq!(app.yank_register.as_ref().unwrap().text, "first 😊\n");

    // x on a newline does not accidentally concatenate adjacent lines.
    app.composer.as_mut().unwrap().cursor = 6;
    app.handle_composer_key(key('x'));
    assert_eq!(app.composer.as_ref().unwrap().body, "irst 😊\nsecond");
    assert_eq!(app.yank_register.as_ref().unwrap().text, "first 😊\n");
}

#[test]
fn compose_and_contacts_share_unicode_word_motions() {
    let mut compose = Composer::new();
    compose.to = "first 😊-second".into();
    compose.cursor = 0;
    compose.move_word_kind(false, true);
    let mut contact = ContactEdit::new(None);
    contact.name = compose.to.clone();
    contact.cursor = 0;
    contact.move_word(true);
    assert_eq!(compose.cursor, contact.cursor);
    compose.move_word_kind(true, true);
    contact.move_word(false);
    assert_eq!(compose.cursor, contact.cursor);
    assert_eq!(contact.cursor, 0);
}

#[test]
fn unrelated_worker_failure_cannot_unlock_or_discard_an_inflight_send() {
    use crate::worker::{RuntimeEvent, WorkerEvent, WorkerEventKind, WorkerHandle};
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;
    let root = tempfile::tempdir().unwrap();
    let (tx, rx) = sync_channel(16);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None, // Fail SMTP deliberately: never reach a network relay.
        tx,
    );
    let config: crate::config::Config = toml::from_str(
        "[[accounts]]\nname = \"Local\"\nsource = \"maildir:///tmp/mail\"\noutgoing = \"sendmail:///usr/sbin/sendmail\"\nfrom = \"sender@example.org\""
    ).unwrap();
    let mut app = super::App::new(&config, vec![worker]);
    // The test exercises an active SMTP send, not the disconnected Outbox path.
    // Account capabilities are ordinarily set by the Connected worker event.
    app.accounts[0].capabilities = Some(crate::model::Capabilities::MAILDIR);
    let mut composer = Composer::new();
    composer.to = "friend@example.net".into();
    composer.subject = "Don't lose this".into();
    composer.body = "Unsent private message".into();
    app.composer = Some(composer);
    app.send_composer();
    let (account_id, send_id) = app.pending_send.expect("send queued");
    assert_eq!(account_id, 0);
    assert!(app.composer.as_ref().unwrap().sending);
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: send_id.saturating_add(1000),
        kind: WorkerEventKind::Error("unrelated mailbox error".into()),
    });
    assert!(
        app.composer.as_ref().unwrap().sending,
        "unrelated error cannot end a send"
    );
    assert_eq!(app.pending_send, Some((account_id, send_id)));
    let RuntimeEvent::ForegroundWorker { event, .. } =
        rx.recv_timeout(Duration::from_secs(2)).unwrap()
    else {
        panic!("expected worker response");
    };
    assert_eq!(event.request_id, send_id);
    app.handle_worker_event(event);
    assert!(app.pending_send.is_none());
    let composer = app.composer.as_ref().expect("unsent composer preserved");
    assert!(!composer.sending);
    assert_eq!(composer.body, "Unsent private message");
    assert_eq!(composer.to, "friend@example.net");
}

#[test]
fn draft_replacement_failure_only_clears_matching_append_request() {
    use crate::worker::{WorkerEvent, WorkerEventKind, WorkerHandle};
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
    let config: crate::config::Config =
        toml::from_str("[[accounts]]\nname = \"Local\"\nsource = \"maildir:///tmp/mail\"").unwrap();
    let mut app = super::App::new(&config, vec![worker]);
    let source = super::DraftSource {
        mailbox: "Drafts".into(),
        id: MessageId("original".into()),
    };
    app.pending_draft_replacements
        .insert((0, 10), source.clone());
    app.pending_draft_replacements.insert((0, 11), source);
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 10,
        kind: WorkerEventKind::DraftSaveFailed {
            mailbox: "Drafts".into(),
            error: "offline".into(),
        },
    });
    assert!(!app.pending_draft_replacements.contains_key(&(0, 10)));
    assert!(app.pending_draft_replacements.contains_key(&(0, 11)));
}

#[test]
fn rounded_borders_apply_to_every_theme() {
    let config: crate::config::Config = toml::from_str("[ui]\nborder_style = \"rounded\"").unwrap();
    let app = super::App::new(&config, vec![]);
    assert!(
        app.themes
            .iter()
            .all(|theme| theme.border_type == BorderType::Rounded)
    );
}

#[test]
fn space_marking_a_mail_range_is_idempotent_and_toggleable() {
    let ids = [
        MessageId("1".into()),
        MessageId("2".into()),
        MessageId("3".into()),
    ];
    let mut marked = std::collections::HashSet::new();
    super::toggle_message_marks(&mut marked, &ids[0..1]);
    assert!(marked.contains(&ids[0]));
    super::toggle_message_marks(&mut marked, &ids[0..2]);
    assert_eq!(marked.len(), 2);
    super::toggle_message_marks(&mut marked, &ids[0..2]);
    assert!(marked.is_empty());
    super::toggle_message_marks(&mut marked, &ids);
    assert_eq!(marked.len(), 3);
}

#[test]
fn escape_clears_mail_marks_and_visual_selection_before_closing_reader() {
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.message_open = true;
    app.message_marked.insert(MessageId("chosen".into()));
    app.visual_anchor = Some(0);
    app.reader_navigation.visual_anchor = Some(ReaderPosition { line: 0, column: 0 });
    app.handle_command(crate::app::Command::Escape);
    assert!(app.message_marked.is_empty());
    assert!(app.visual_anchor.is_none());
    assert!(app.reader_navigation.visual_anchor.is_none());
    assert!(app.message_open, "first Escape must keep the reader open");
}

#[test]
fn compose_normal_a_never_crosses_a_newline() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let cases = [
        ("abc\ndef", 2, 3, "abcX\ndef"),
        // On the newline itself, append before it, never on the next row.
        ("abc\ndef", 3, 3, "abcX\ndef"),
        ("abc\n\nnext", 4, 4, "abc\nX\nnext"),
        ("last", 4, 4, "lastX"),
        ("", 0, 0, "X"),
        ("αβ\nnext", 1, 2, "αβX\nnext"),
    ];
    for (body, at, expected_cursor, expected_body) in cases {
        let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
        let mut app = super::App::new(&config, vec![]);
        let mut composer = Composer::new();
        composer.switch_field(ComposeField::Body);
        composer.body = body.into();
        composer.cursor = at;
        composer.mode = ComposeMode::Normal;
        app.composer = Some(composer);

        app.handle_composer_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        let composer = app.composer.as_ref().unwrap();
        assert_eq!(
            composer.cursor, expected_cursor,
            "append position in {body:?}"
        );
        assert_eq!(composer.mode, ComposeMode::Insert);

        app.handle_composer_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT));
        assert_eq!(
            app.composer.as_ref().unwrap().body,
            expected_body,
            "{body:?}"
        );
    }
}

#[test]
fn reply_r_and_uppercase_r_use_72_columns_and_preserve_quoted_patches() {
    use unicode_width::UnicodeWidthStr;

    let patch_line = format!("diff --git a/{} b/{}", "test".repeat(25), "test".repeat(25));
    let raw = format!(
        "From: Reviewer <reviewer@example.org>\r\nSubject: Re: [PATCH] test\r\nMessage-ID: <patch@example.org>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{patch_line}\r\n+{}\r\n",
        "code".repeat(25),
    );
    let id = MessageId("patch".into());
    let message = crate::mail::parse_summary(
        id.clone(),
        raw.as_bytes(),
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    let original = crate::mail::parse_body(id, raw.as_bytes()).unwrap();
    let prose = "The change looks reasonable, but I would prefer an additional regression test that exercises the end of a logical line before the patch is applied.";

    for quoted in [false, true] {
        let mut composer = Composer::reply(&message, Some(&original), quoted);
        assert!(
            composer.reply_wrap,
            "both r and R must enable reply wrapping"
        );
        assert_eq!(composer.field, ComposeField::Body);
        assert_eq!(composer.cursor, 0);
        for ch in prose.chars() {
            composer.insert_char(ch);
        }
        assert!(
            composer
                .body
                .lines()
                .filter(|line| !line.starts_with('>') && !line.starts_with("On "))
                .all(|line| UnicodeWidthStr::width(line) <= 72),
            "typed reply prose must have physical newlines: {:?}",
            composer.body
        );
        let transmitted = super::outgoing_from_composer(&composer, "me@example.org").unwrap();
        assert_eq!(transmitted.body, composer.outgoing_plain_body());
        assert!(transmitted.body.contains("\n"));
        if quoted {
            assert!(transmitted.body.contains(&format!("> {patch_line}")));
            assert!(
                transmitted
                    .body
                    .contains(&format!("> +{}", "code".repeat(25)))
            );
        } else {
            assert!(!transmitted.body.contains(&patch_line));
        }
    }
}

#[test]
fn reply_wrapping_covers_pasted_text_unicode_undo_and_unmodified_code() {
    use unicode_width::UnicodeWidthStr;

    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.reply_wrap = true;
    let text = format!("{} {}", "界".repeat(35), "more words to wrap here");
    let quoted = format!("> {}", "long quoted patch source ".repeat(8));
    let indented = format!("    {}", "keep code indentation ".repeat(8));
    let link = format!("https://example.org/{}", "long".repeat(30));
    composer.body = format!("{text}\n{quoted}\n{indented}\n{link}\n");
    let unchanged = composer.body.clone();
    let outbound = super::outgoing_from_composer(&composer, "me@example.org").unwrap();
    assert_eq!(composer.body, unchanged, "send must never mutate the draft");
    assert!(
        outbound
            .body
            .starts_with(&format!("{}\nmore", "界".repeat(35)))
    );
    assert!(outbound.body.contains(&quoted));
    assert!(outbound.body.contains(&indented));
    assert!(outbound.body.contains(&link));
    assert!(
        outbound
            .body
            .lines()
            .any(|line| UnicodeWidthStr::width(line) == 70)
    );

    composer.body = format!("{} bc", "a".repeat(70));
    composer.cursor = composer.body.chars().count();
    let before = composer.body.clone();
    composer.insert_char('d');
    assert_eq!(composer.body, format!("{}\nbcd", "a".repeat(70)));
    composer.undo_edit(false);
    assert_eq!(
        composer.body, before,
        "automatic wrap and character are one undo step"
    );

    let mut ordinary = Composer::new();
    ordinary.body = text.clone();
    assert!(!ordinary.reply_wrap);
    assert_eq!(ordinary.outgoing_plain_body(), text);
}

#[test]
fn reply_wrapping_setting_survives_drafts_and_older_drafts_still_load() {
    let mut composer = Composer::new();
    composer.reply_wrap = true;
    let mut saved = serde_json::to_value(&composer).unwrap();
    let restored: Composer = serde_json::from_value(saved.clone()).unwrap();
    assert!(restored.reply_wrap);

    saved.as_object_mut().unwrap().remove("reply_wrap");
    let legacy: Composer = serde_json::from_value(saved).unwrap();
    assert!(!legacy.reply_wrap);
}

#[test]
fn compose_wrapped_lines_use_visual_jk_and_preserve_draft() {
    use crossterm::event::KeyCode;
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "abcdefghijklmnop\nshort\nabcdefghijklmnop".into();
    composer.body_view_width = 5;
    composer.cursor = 2;
    let original = composer.body.clone();
    assert_eq!(composer.body_rows().len(), 9);
    assert!(composer.apply_motion(KeyCode::Char('j'), 1));
    assert_eq!(composer.cursor, 7, "j moves one wrapped terminal row");
    assert!(composer.apply_motion(KeyCode::Char('j'), 1));
    assert_eq!(composer.cursor, 12);
    assert!(composer.apply_motion(KeyCode::Char('k'), 1));
    assert_eq!(composer.cursor, 7);
    assert_eq!(composer.body, original);
}

#[test]
fn compose_yy_p_p_and_undo_preserve_linewise_unicode() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Normal;
    composer.body = "αβ\nsecond\nthird".into();
    composer.cursor = 0;
    app.composer = Some(composer);
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    app.handle_composer_key(key('y'));
    app.handle_composer_key(key('y'));
    assert_eq!(
        app.yank_register.as_ref().unwrap(),
        &super::YankRegister {
            text: "αβ\n".into(),
            linewise: true,
        }
    );
    app.handle_composer_key(key('p'));
    assert_eq!(app.composer.as_ref().unwrap().body, "αβ\nαβ\nsecond\nthird");
    app.handle_composer_key(key('P'));
    assert_eq!(
        app.composer.as_ref().unwrap().body,
        "αβ\nαβ\nαβ\nsecond\nthird"
    );
    app.handle_composer_key(key('u'));
    assert_eq!(app.composer.as_ref().unwrap().body, "αβ\nαβ\nsecond\nthird");
    app.handle_composer_key(key('u'));
    assert_eq!(app.composer.as_ref().unwrap().body, "αβ\nsecond\nthird");
}

#[test]
fn compose_visual_yank_and_paste_work_without_system_clipboard() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Normal;
    composer.body = "hello world".into();
    composer.cursor = 6;
    app.composer = Some(composer);
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    app.handle_composer_key(key('v'));
    for _ in 0..4 {
        app.handle_composer_key(key('l'));
    }
    app.handle_composer_key(key('y'));
    assert_eq!(app.yank_register.as_ref().unwrap().text, "world");
    assert_eq!(app.composer.as_ref().unwrap().mode, ComposeMode::Normal);
    app.composer.as_mut().unwrap().cursor = 0;
    app.handle_composer_key(key('p'));
    assert_eq!(app.composer.as_ref().unwrap().body, "hworldello world");
    app.composer.as_mut().unwrap().cursor = 1;
    app.handle_composer_key(key('v'));
    app.handle_composer_key(key('l'));
    app.handle_composer_key(key('p'));
    assert_eq!(app.composer.as_ref().unwrap().body, "hworldrldello world");
    assert_eq!(app.yank_register.as_ref().unwrap().text, "world");
    app.handle_composer_key(key('u'));
    assert_eq!(app.composer.as_ref().unwrap().body, "hworldello world");
}

#[test]
fn compose_linewise_paste_at_end_and_counted_yank() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Normal;
    composer.body = "one\ntwo\nthree".into();
    composer.cursor = 0;
    app.composer = Some(composer);
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    app.handle_composer_key(key('2'));
    app.handle_composer_key(key('y'));
    app.handle_composer_key(key('y'));
    assert_eq!(app.yank_register.as_ref().unwrap().text, "one\ntwo\n");
    app.composer.as_mut().unwrap().cursor = 8; // 'three' at EOF
    app.handle_composer_key(key('p'));
    assert_eq!(
        app.composer.as_ref().unwrap().body,
        "one\ntwo\nthree\none\ntwo"
    );
}

#[test]
fn compose_linewise_paste_into_empty_body_has_no_leading_blank_line() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Normal;
    app.composer = Some(composer);
    app.yank_register = Some(super::YankRegister {
        text: "first\n".into(),
        linewise: true,
    });
    let key = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE);
    app.handle_composer_key(key);
    assert_eq!(app.composer.as_ref().unwrap().body, "first");
}

#[test]
fn compose_paste_into_header_keeps_it_single_line_and_register_is_ephemeral() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Subject);
    composer.mode = ComposeMode::Normal;
    composer.subject = "x".into();
    composer.cursor = 0;
    app.composer = Some(composer);
    app.yank_register = Some(super::YankRegister {
        text: "first\nsecond".into(),
        linewise: false,
    });
    let key = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE);
    app.handle_composer_key(key);
    assert_eq!(app.composer.as_ref().unwrap().subject, "xfirst second");
    let stored = serde_json::to_string(app.composer.as_ref().unwrap()).unwrap();
    assert!(!stored.contains("yank_register"));
}

#[test]
fn compose_header_yank_and_paste_work_for_every_address_and_subject_field() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

    for field in [
        ComposeField::To,
        ComposeField::Cc,
        ComposeField::Bcc,
        ComposeField::Subject,
    ] {
        let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
        let mut app = super::App::new(&config, vec![]);
        app.contacts_autocomplete = true;
        app.contacts
            .upsert("Alex", "alex@example.org", true)
            .unwrap();
        let mut composer = Composer::new();
        composer.switch_field(field);
        *composer.field_mut() = "Alex".into();
        composer.cursor = composer.char_count();
        assert_eq!(composer.mode, ComposeMode::Insert);
        app.composer = Some(composer);

        let is_recipient = field != ComposeField::Subject;
        assert_eq!(
            !app.contact_suggestions().is_empty(),
            is_recipient,
            "autocomplete should be visible only in recipient fields: {field:?}"
        );
        app.handle_composer_key(esc);
        assert_eq!(app.composer.as_ref().unwrap().mode, ComposeMode::Normal);
        assert_eq!(app.composer.as_ref().unwrap().field_value(), "Alex");

        // yy yanks all of a single-line header even when its cursor is
        // at the end after Tab/field navigation.
        app.handle_composer_key(key('y'));
        app.handle_composer_key(key('y'));
        assert_eq!(
            app.yank_register.as_ref().unwrap().text,
            "Alex",
            "{field:?}"
        );
        assert!(!app.yank_register.as_ref().unwrap().linewise);

        // V should select the whole field, not a zero-width selection.
        app.handle_composer_key(key('V'));
        assert_eq!(app.composer.as_ref().unwrap().visual_range(), Some((0, 4)));
        app.handle_composer_key(key('y'));
        assert_eq!(
            app.yank_register.as_ref().unwrap().text,
            "Alex",
            "{field:?}"
        );
        assert_eq!(app.composer.as_ref().unwrap().mode, ComposeMode::Normal);

        // v at the end of a header must select the final character.
        app.handle_composer_key(key('v'));
        app.handle_composer_key(key('y'));
        assert_eq!(app.yank_register.as_ref().unwrap().text, "x", "{field:?}");
        app.handle_composer_key(key('Y'));
        assert_eq!(app.yank_register.as_ref().unwrap().text, "Alex");

        // Paste and undo work in the same field, without changing the
        // register or any of the other Compose fields.
        app.handle_composer_key(key('P'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "AleAlexx",
            "{field:?}"
        );
        app.handle_composer_key(key('u'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "Alex",
            "{field:?}"
        );
        app.composer.as_mut().unwrap().cursor = 0;
        app.handle_composer_key(key('p'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "AAlexlex",
            "{field:?}"
        );
        app.handle_composer_key(key('u'));
        assert_eq!(app.composer.as_ref().unwrap().field_value(), "Alex");
    }
}

#[test]
fn compose_yank_register_pastes_between_recipient_fields_and_subject() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.to = "person@example.org".into();
    composer.mode = ComposeMode::Normal;
    composer.cursor = composer.to.chars().count();
    app.composer = Some(composer);
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);

    app.handle_composer_key(key('Y'));
    assert_eq!(
        app.yank_register.as_ref().unwrap().text,
        "person@example.org"
    );
    for field in [ComposeField::Cc, ComposeField::Bcc, ComposeField::Subject] {
        app.composer.as_mut().unwrap().switch_field(field);
        app.handle_composer_key(key('p'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "person@example.org",
            "{field:?}"
        );
    }
    assert_eq!(app.composer.as_ref().unwrap().to, "person@example.org");
    assert_eq!(
        app.yank_register.as_ref().unwrap().text,
        "person@example.org"
    );
}

#[test]
fn compose_header_yank_motion_visual_replace_and_multiline_paste_are_safe() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    for field in [
        ComposeField::To,
        ComposeField::Cc,
        ComposeField::Bcc,
        ComposeField::Subject,
    ] {
        let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
        let mut app = super::App::new(&config, vec![]);
        let mut composer = Composer::new();
        composer.switch_field(field);
        *composer.field_mut() = "Aébc".into();
        composer.cursor = 1;
        composer.mode = ComposeMode::Normal;
        app.composer = Some(composer);

        // y$ uses Unicode character positions, not UTF-8 byte offsets.
        app.handle_composer_key(key('y'));
        app.handle_composer_key(key('$'));
        assert_eq!(app.yank_register.as_ref().unwrap().text, "ébc");
        app.composer.as_mut().unwrap().cursor = 0;
        app.handle_composer_key(key('v'));
        app.handle_composer_key(key('l'));
        app.handle_composer_key(key('p'));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "ébcbc",
            "{field:?}"
        );
        assert_eq!(app.yank_register.as_ref().unwrap().text, "ébc");
        app.handle_composer_key(key('u'));
        assert_eq!(app.composer.as_ref().unwrap().field_value(), "Aébc");

        // Reader/body yanks may contain newlines. A header paste must
        // normalize those into spaces rather than inject header breaks.
        app.yank_register = Some(super::YankRegister {
            text: "one\ntwo".into(),
            linewise: true,
        });
        app.composer.as_mut().unwrap().cursor = 0;
        app.handle_composer_key(key('P'));
        assert_eq!(app.composer.as_ref().unwrap().field_value(), "one twoAébc");
        assert!(!app.composer.as_ref().unwrap().field_value().contains('\n'));
        app.handle_composer_key(key('u'));
        assert_eq!(app.composer.as_ref().unwrap().field_value(), "Aébc");
    }
}

#[test]
fn compose_neoscroll_advances_one_display_row_per_tick() {
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "x\n".repeat(70);
    composer.body_view_width = 20;
    composer.cursor = 0;
    composer.queue_body_smooth_scroll(SMOOTH_SCROLL_ROWS);
    assert_eq!(composer.body_smooth_target, Some(22));
    composer.advance_body_smooth_scroll();
    assert_eq!(composer.cursor, 2);
    assert!(composer.body_smooth_target.is_some());
    // Repeated Ctrl-j extends the destination from the existing target.
    composer.queue_body_smooth_scroll(SMOOTH_SCROLL_ROWS);
    assert_eq!(composer.body_smooth_target, Some(44));
    for _ in 0..43 {
        composer.advance_body_smooth_scroll();
    }
    assert!(composer.body_smooth_target.is_none());
    assert_eq!(composer.cursor, 88);
    composer.queue_body_smooth_scroll(-SMOOTH_SCROLL_ROWS);
    for _ in 0..22 {
        composer.advance_body_smooth_scroll();
    }
    assert_eq!(composer.cursor, 44);
}

#[test]
fn compose_soft_wrap_neoscroll_does_not_skip_boundaries() {
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "abcdefghijklmnopqrstuvwxyz".into();
    composer.body_view_width = 5;
    composer.cursor = 0;
    composer.queue_body_smooth_scroll(SMOOTH_SCROLL_ROWS);
    for _ in 0..10 {
        composer.advance_body_smooth_scroll();
    }
    assert!(composer.body_smooth_target.is_none());
    assert_eq!(
        super::compose_body_cursor_row(&composer.body_rows(), composer.cursor),
        5
    );
}

#[test]
fn compose_contact_suggestions_accept_control_jk() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.contacts_autocomplete = true;
    app.contacts
        .upsert("Alex One", "alex1@example.org", true)
        .unwrap();
    app.contacts
        .upsert("Alex Two", "alex2@example.org", true)
        .unwrap();
    let mut composer = Composer::new();
    composer.to = "Alex".into();
    composer.cursor = 4;
    app.composer = Some(composer);
    assert!(app.contact_suggestions().len() >= 2);
    let control = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
    app.handle_composer_key(control('j'));
    assert_eq!(app.composer.as_ref().unwrap().contact_suggestion, 1);
    app.handle_composer_key(control('k'));
    assert_eq!(app.composer.as_ref().unwrap().contact_suggestion, 0);
}

#[test]
fn compose_tab_accepts_highlighted_contact_before_advancing() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    for (field, next) in [
        (ComposeField::To, ComposeField::Cc),
        (ComposeField::Cc, ComposeField::Bcc),
        (ComposeField::Bcc, ComposeField::Subject),
    ] {
        let mut app = super::App::new(&config, vec![]);
        app.setup = None;
        app.contacts_autocomplete = true;
        app.contacts = crate::contacts::ContactBook::default();
        app.contacts
            .upsert("Alex One", "alex1@example.org", true)
            .unwrap();
        app.contacts
            .upsert("Alex Two", "alex2@example.org", true)
            .unwrap();
        let mut composer = Composer::new();
        composer.switch_field(field);
        *composer.field_mut() = "Alex".into();
        composer.cursor = 4;
        composer.mode = ComposeMode::Insert;
        app.composer = Some(composer);
        let suggestions = app.contact_suggestions();
        assert_eq!(suggestions.len(), 2);
        let expected = app.contacts.entries[suggestions[1]].email.clone();
        app.handle_composer_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        app.handle_composer_key(tab);
        let composer = app.composer.as_ref().unwrap();
        assert_eq!(composer.field, field);
        assert!(composer.field_value().contains(&expected));
        assert!(app.contact_suggestions().is_empty());
        app.handle_composer_key(tab);
        assert_eq!(app.composer.as_ref().unwrap().field, next);
    }
}

#[test]
fn escape_clears_contacts_marks_without_closing_manager() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut modal = crate::contacts::ContactsModal {
        visual_anchor: Some(0),
        ..Default::default()
    };
    modal.marked.insert("person@example.com".into());
    let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.handle_contacts_modal_key(&mut modal, escape));
    assert!(modal.marked.is_empty());
    assert!(modal.visual_anchor.is_none());
}

#[test]
fn contacts_help_is_searchable_and_navigable_without_closing_contacts() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut modal = crate::contacts::ContactsModal::default();
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    app.handle_contacts_modal_key(&mut modal, key('?'));
    assert!(modal.help);
    for ch in "favorite".chars() {
        app.handle_contacts_modal_key(&mut modal, key(ch));
    }
    assert_eq!(modal.help_query, "favorite");
    let matches =
        crate::app::ranked_help_matches(crate::app::CONTACT_HELP_ENTRIES, &modal.help_query);
    assert!(!matches.is_empty());
    assert!(
        crate::app::CONTACT_HELP_ENTRIES[matches[0]]
            .description
            .contains("favorite")
    );
    app.handle_contacts_modal_key(&mut modal, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!modal.help);
    assert!(app.contacts_modal.is_none());
}

#[test]
fn contacts_visual_and_space_marks_support_bulk_actions() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.contacts_writable = true;
    app.contacts.entries.clear();
    for index in 0..30 {
        app.contacts
            .upsert(
                &format!("Name{index:02}"),
                &format!("name{index:02}@example.org"),
                true,
            )
            .unwrap();
    }
    let mut modal = crate::contacts::ContactsModal {
        matches: app.contacts.filtered(""),
        view_height: 10,
        ..Default::default()
    };
    let key = |ch, modifiers| KeyEvent::new(KeyCode::Char(ch), modifiers);
    app.handle_contacts_modal_key(&mut modal, key('V', KeyModifiers::SHIFT));
    app.handle_contacts_modal_key(&mut modal, key('3', KeyModifiers::NONE));
    app.handle_contacts_modal_key(&mut modal, key('j', KeyModifiers::NONE));
    assert_eq!(modal.visual_range(), Some((0, 3)));
    app.handle_contacts_modal_key(&mut modal, key(' ', KeyModifiers::NONE));
    assert!(modal.visual_range().is_none());
    assert_eq!(modal.marked.len(), 4);
    app.handle_contacts_modal_key(&mut modal, key('p', KeyModifiers::NONE));
    assert!(app.contacts.entries.iter().all(|contact| !contact.favorite));
    assert_eq!(modal.marked.len(), 4);
    app.handle_contacts_modal_key(&mut modal, key('f', KeyModifiers::NONE));
    assert_eq!(
        app.contacts.entries.iter().filter(|c| c.favorite).count(),
        4
    );
    assert!(modal.marked.is_empty());
    app.handle_contacts_modal_key(&mut modal, key('v', KeyModifiers::NONE));
    app.handle_contacts_modal_key(&mut modal, key('2', KeyModifiers::NONE));
    app.handle_contacts_modal_key(&mut modal, key('j', KeyModifiers::NONE));
    assert_eq!(modal.action_ids(&app.contacts).len(), 3);
    app.handle_contacts_modal_key(&mut modal, key('d', KeyModifiers::NONE));
    assert!(modal.confirm_delete);
    app.handle_contacts_modal_key(&mut modal, key('y', KeyModifiers::NONE));
    assert_eq!(app.contacts.entries.len(), 27);
    assert!(modal.visual_anchor.is_none());
}

#[test]
fn editing_recipient_resets_autocomplete_dismissal() {
    let mut composer = Composer::new();
    composer.dismissed_contact_query = Some("Ja".into());
    composer.insert_char('J');
    assert!(composer.dismissed_contact_query.is_none());
    composer.dismissed_contact_query = Some("J".into());
    composer.switch_field(ComposeField::Cc);
    assert!(composer.dismissed_contact_query.is_none());
    assert_eq!(composer.contact_suggestion, 0);
    composer.insert_char('J');
    composer.dismissed_contact_query = Some("J".into());
    composer.backspace();
    assert!(composer.dismissed_contact_query.is_none());
}

#[test]
fn mail_search_matches_typos_as_subsequences_but_ranks_contiguous_first() {
    let query = "calinv";
    assert!(super::mail_fuzzy_score("Calendar invitation", query).is_some());
    assert!(super::mail_fuzzy_score("Invoice", query).is_none());
    assert!(
        super::mail_fuzzy_score("calendar", "cal")
            > super::mail_fuzzy_score("c a l service", "cal")
    );
    assert!(super::mail_fuzzy_score("Patch from Takashi", "pft").is_some());
}

#[test]
fn reader_scroll_follows_wrapped_visual_rows_not_logical_lines() {
    // Forty logical lines can occupy 140 physical rows after wrapping.
    // Each j motion must keep the resulting terminal row on screen.
    let view_height = 15;
    let max_scroll = 160;
    let mut scroll = 0;
    for visual_cursor_row in 12..145 {
        scroll =
            reader_scroll_for_visual_cursor(scroll, visual_cursor_row, view_height, max_scroll);
        assert!(
            visual_cursor_row >= scroll,
            "cursor scrolled above viewport at row {visual_cursor_row}"
        );
        assert!(
            visual_cursor_row < scroll + view_height,
            "cursor disappeared below viewport at row {visual_cursor_row}"
        );
    }
    for visual_cursor_row in (12..145).rev() {
        scroll =
            reader_scroll_for_visual_cursor(scroll, visual_cursor_row, view_height, max_scroll);
        assert!(visual_cursor_row >= scroll && visual_cursor_row < scroll + view_height);
    }
}

#[test]
fn reader_scroll_respects_short_viewports_and_end_of_document() {
    assert_eq!(reader_scroll_for_visual_cursor(0, 5, 1, 20), 5);
    assert_eq!(reader_scroll_for_visual_cursor(0, 19, 10, 10), 10);
    assert_eq!(reader_scroll_for_visual_cursor(8, 4, 10, 20), 1);
}

#[test]
fn alt_a_opens_account_setup_without_stealing_compose_ctrl_a() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config =
        toml::from_str("[[accounts]]\nname = \"Test\"\nsource = \"maildir:///tmp/mail\"").unwrap();
    let mut app = super::App::new(&config, vec![]);
    assert!(app.setup.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(app.setup.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT));
    assert!(app.setup.is_some());
}

#[test]
fn received_attachment_help_is_searchable_and_keeps_viewer_open() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config =
        toml::from_str("[[accounts]]\nname = \"Test\"\nsource = \"maildir:///tmp/mail\"").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.attachment_picker_visible = true;
    app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT));
    assert!(app.help_visible);
    assert!(app.attachment_picker_visible);
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    assert_eq!(app.help_query, "s");
    assert!(app.help_matches().iter().any(|&index| {
        super::ATTACHMENT_HELP_ENTRIES[index]
            .description
            .contains("save")
    }));
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.help_visible);
    assert!(app.attachment_picker_visible);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.attachment_picker_visible);
}

#[test]
fn mute_toggle_drops_queued_alerts_and_restores_desktop_notifications() {
    let config: crate::config::Config =
        toml::from_str("[ui]\nnew_mail_notifications = true\nnew_mail_bell = true")
            .expect("valid config");
    let mut app = super::App::new(&config, vec![]);
    app.new_mail_notices.push_back(super::NewMailNotice {
        account: "University".into(),
        count: 1,
        sender: String::new(),
        subject: "test".into(),
        excerpt: String::new(),
    });
    app.new_mail_bell_pending = true;
    app.new_mail_since_launch = 3;
    app.handle_command(super::Command::ToggleNotifications);
    assert!(!app.notifications_enabled());
    assert!(app.take_new_mail_notice().is_none());
    assert!(!app.take_new_mail_bell());
    assert_eq!(app.new_mail_count(), 0);
    app.handle_command(super::Command::ToggleNotifications);
    assert!(app.notifications_enabled());
}

#[test]
fn nearby_previews_favor_direction_with_bounded_normal_and_fast_windows() {
    assert_eq!(
        preview_neighbor_positions(5, 10, 1, false),
        vec![6, 7, 8, 9, 4, 3, 2, 1, 0]
    );
    assert_eq!(
        preview_neighbor_positions(5, 10, -1, false),
        vec![4, 3, 2, 1, 0, 6, 7, 8, 9]
    );
    let normal = preview_neighbor_positions(50, 200, 1, false);
    assert_eq!(&normal[..12], &(51..=62).collect::<Vec<_>>());
    assert_eq!(&normal[12..], &(44..=49).rev().collect::<Vec<_>>());
    assert_eq!(normal.len(), 18);
    let fast = preview_neighbor_positions(50, 200, -1, true);
    assert_eq!(&fast[..22], &(28..=49).rev().collect::<Vec<_>>());
    assert_eq!(&fast[22..], &(51..=58).collect::<Vec<_>>());
    assert_eq!(fast.len(), 30);
    assert_eq!(preview_neighbor_positions(0, 3, 1, false), vec![1, 2]);
    assert_eq!(preview_neighbor_positions(2, 3, -1, false), vec![1, 0]);
    assert!(preview_neighbor_positions(3, 3, 1, false).is_empty());
    assert!(preview_neighbor_positions(0, 0, -1, true).is_empty());
}

#[test]
fn smooth_scroll_prefetches_immediate_rows_then_destination_without_duplicates() {
    let positions = preview_travel_positions(5, 27, 100);
    assert_eq!(&positions[..7], &[5, 6, 7, 8, 27, 26, 28]);
    assert_eq!(
        positions.len(),
        positions
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .len()
    );
    let backwards = preview_travel_positions(30, 8, 100);
    assert_eq!(&backwards[..7], &[30, 29, 28, 27, 8, 9, 7]);
    assert!(preview_travel_positions(100, 0, 100).is_empty());
    assert!(preview_travel_positions(0, 100, 100).is_empty());
    assert_eq!(preview_travel_positions(0, 0, 1), vec![0]);
}

#[test]
fn preview_size_budget_accounts_for_decoded_html_and_plain_text() {
    use super::preview_body_bytes;
    use crate::model::{HtmlLine, HtmlSpan, HtmlSpanStyle, MessageBody};
    let body = MessageBody {
        id: MessageId("test".into()),
        plain_text: Some("plain".into()),
        plain_fallback: None,
        html_source: Some("<p>html</p>".into()),
        html_text: Some("html".into()),
        html_lines: Some(std::sync::Arc::new(vec![HtmlLine {
            spans: vec![HtmlSpan {
                text: "rich".into(),
                style: HtmlSpanStyle {
                    link: Some("https://example.org".into()),
                    ..Default::default()
                },
            }],
        }])),
        html_renderer: None,
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };
    assert_eq!(preview_body_bytes(&body), 5 + 11 + 4 + 4 + 19);
}

#[test]
fn list_navigation_is_bounded() {
    assert_eq!(bounded_index(0, 5, -1), 0);
    assert_eq!(bounded_index(3, 5, 10), 4);
    assert_eq!(bounded_index(0, 0, 1), 0);
}

#[test]
fn message_view_keeps_neovim_style_scrolloff() {
    // At the bottom of a 100-message list in a 20-row viewport, moving up
    // should let the cursor rise inside the viewport before the viewport moves.
    assert_eq!(message_view_offset(80, 99, 100, 20), 80);
    assert_eq!(message_view_offset(80, 95, 100, 20), 80);
    assert_eq!(message_view_offset(80, 90, 100, 20), 80);
    assert_eq!(message_view_offset(80, 83, 100, 20), 79);

    // Likewise, moving down through the middle does not pin the cursor to
    // the bottom row; scrolling begins only inside the scrolloff guard.
    assert_eq!(message_view_offset(20, 30, 100, 20), 20);
    assert_eq!(message_view_offset(20, 36, 100, 20), 21);
}

#[test]
fn contact_editor_normal_motions_and_backspace_work_in_both_fields() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut modal = ContactsModal {
        edit: Some(ContactEdit::new(None)),
        ..ContactsModal::default()
    };
    let send = |app: &mut super::App, modal: &mut ContactsModal, code| {
        app.handle_contacts_modal_key(modal, KeyEvent::new(code, KeyModifiers::NONE));
    };
    let editor = modal.edit.as_mut().unwrap();
    editor.name = "Ada Lovelace".into();
    editor.email = "ada@example.org".into();
    editor.cursor = editor.name.chars().count();

    // Esc from Insert must not cancel the editor; Normal motions apply.
    send(&mut app, &mut modal, KeyCode::Esc);
    assert_eq!(modal.edit.as_ref().unwrap().mode, ComposeMode::Normal);
    for (is_email, original) in [(false, "Ada Lovelace"), (true, "ada@example.org")] {
        if is_email {
            send(&mut app, &mut modal, KeyCode::Tab);
        }
        send(&mut app, &mut modal, KeyCode::Char('H'));
        assert_eq!(modal.edit.as_ref().unwrap().cursor, 0);
        send(&mut app, &mut modal, KeyCode::Backspace);
        assert_eq!(modal.edit.as_ref().unwrap().cursor, 0);
        send(&mut app, &mut modal, KeyCode::Char('L'));
        assert_eq!(
            modal.edit.as_ref().unwrap().cursor,
            original.chars().count()
        );
        send(&mut app, &mut modal, KeyCode::Backspace);
        assert_eq!(
            modal.edit.as_ref().unwrap().cursor,
            original.chars().count() - 1
        );
        assert_eq!(modal.edit.as_ref().unwrap().value(), original);
        send(&mut app, &mut modal, KeyCode::Char('v'));
        send(&mut app, &mut modal, KeyCode::Char('H'));
        assert_eq!(modal.edit.as_ref().unwrap().cursor, 0);
        assert_eq!(modal.edit.as_ref().unwrap().mode, ComposeMode::Visual);
        send(&mut app, &mut modal, KeyCode::Esc);
        assert_eq!(modal.edit.as_ref().unwrap().mode, ComposeMode::Normal);
    }
}

#[test]
fn contact_editor_x_cuts_into_register_for_name_and_email_and_visual_ranges() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut modal = ContactsModal {
        edit: Some(ContactEdit::new(None)),
        ..ContactsModal::default()
    };
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    {
        let editor = modal.edit.as_mut().unwrap();
        editor.name = "Jazz".into();
        editor.email = "jazz@example.org".into();
        editor.cursor = 0;
    }
    app.handle_contacts_modal_key(&mut modal, esc);
    app.handle_contacts_modal_key(&mut modal, key('x'));
    assert_eq!(app.yank_register.as_ref().unwrap().text, "J");
    assert_eq!(modal.edit.as_ref().unwrap().name, "azz");
    app.handle_contacts_modal_key(&mut modal, key('p'));
    assert_eq!(modal.edit.as_ref().unwrap().name, "aJzz");

    app.handle_contacts_modal_key(&mut modal, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    app.handle_contacts_modal_key(&mut modal, key('0'));
    app.handle_contacts_modal_key(&mut modal, key('v'));
    app.handle_contacts_modal_key(&mut modal, key('l'));
    app.handle_contacts_modal_key(&mut modal, key('x'));
    assert_eq!(app.yank_register.as_ref().unwrap().text, "ja");
    assert_eq!(modal.edit.as_ref().unwrap().email, "zz@example.org");
    assert_eq!(modal.edit.as_ref().unwrap().mode, ComposeMode::Normal);
}

#[test]
fn compose_backspace_in_normal_mode_moves_without_deleting() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = Composer::new();
    composer.to = "test@example.org".into();
    composer.cursor = composer.to.chars().count();
    composer.mode = ComposeMode::Normal;
    app.composer = Some(composer);
    app.handle_composer_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    let composer = app.composer.as_ref().unwrap();
    assert_eq!(composer.cursor, "test@example.org".chars().count() - 1);
    assert_eq!(composer.to, "test@example.org");
}

#[test]
fn contact_editor_uses_compose_modal_keys_for_both_fields() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut modal = ContactsModal {
        edit: Some(ContactEdit::new(None)),
        ..ContactsModal::default()
    };
    let key = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
    for ch in "Jazz".chars() {
        app.handle_contacts_modal_key(&mut modal, key(ch));
    }
    assert_eq!(modal.edit.as_ref().unwrap().name, "Jazz");
    app.handle_contacts_modal_key(&mut modal, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(modal.edit.as_ref().unwrap().mode, ComposeMode::Normal);
    app.handle_contacts_modal_key(&mut modal, key('y'));
    app.handle_contacts_modal_key(&mut modal, key('y'));
    assert_eq!(app.yank_register.as_ref().unwrap().text, "Jazz");
    app.handle_contacts_modal_key(&mut modal, ctrl_w);
    assert_eq!(modal.edit.as_ref().unwrap().name, "");
    app.handle_contacts_modal_key(&mut modal, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.handle_contacts_modal_key(&mut modal, key('u'));
    assert_eq!(modal.edit.as_ref().unwrap().name, "Jazz");
    app.handle_contacts_modal_key(&mut modal, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert!(modal.edit.as_ref().unwrap().active_email);
    app.handle_contacts_modal_key(&mut modal, key('p'));
    assert_eq!(modal.edit.as_ref().unwrap().email, "Jazz");
    app.handle_contacts_modal_key(&mut modal, ctrl_w);
    assert!(modal.edit.as_ref().unwrap().email.is_empty());
    app.handle_contacts_modal_key(&mut modal, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.handle_contacts_modal_key(&mut modal, key('u'));
    assert_eq!(modal.edit.as_ref().unwrap().email, "Jazz");
    // A first Escape exits Insert; a second from Normal closes editing.
    app.handle_contacts_modal_key(&mut modal, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(modal.edit.is_none());
}

#[test]
fn draft_resume_decline_keeps_reader_and_accept_opens_composer() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.setup = None;
    let make_pending = || PendingDraft {
        account: 0,
        request_id: 42,
        mailbox: "Drafts".into(),
        message_id: MessageId("draft:42".into()),
        composer: Some(Composer::new()),
    };
    app.message_open = true;
    app.focus = Focus::Preview;
    app.pending_draft = Some(make_pending());
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(app.message_open);
    assert!(app.composer.is_none());
    assert!(app.pending_draft.is_none());
    app.pending_draft = Some(make_pending());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(!app.message_open);
    assert_eq!(
        app.composer
            .as_ref()
            .unwrap()
            .draft_source
            .as_ref()
            .unwrap()
            .mailbox,
        "Drafts"
    );
    assert_eq!(
        app.composer
            .as_ref()
            .unwrap()
            .draft_source
            .as_ref()
            .unwrap()
            .id
            .0,
        "draft:42"
    );
}

#[test]
fn compose_ctrl_w_clears_each_field_or_one_body_line_and_is_undoable() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
    for field in [
        ComposeField::To,
        ComposeField::Cc,
        ComposeField::Bcc,
        ComposeField::Subject,
    ] {
        let mut editor = Composer::new();
        editor.switch_field(field);
        *editor.field_mut() = "Jasmeet (Jazz) Bhatia".into();
        editor.cursor = 4;
        app.composer = Some(editor);
        app.handle_composer_key(ctrl_w);
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "",
            "{field:?}"
        );
        app.handle_composer_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_composer_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
        assert_eq!(
            app.composer.as_ref().unwrap().field_value(),
            "Jasmeet (Jazz) Bhatia"
        );
    }
    let mut editor = Composer::new();
    editor.switch_field(ComposeField::Body);
    editor.body = "first line\nsecond line\nthird".into();
    editor.cursor = "first line\nsec".chars().count();
    app.composer = Some(editor);
    app.handle_composer_key(ctrl_w);
    assert_eq!(app.composer.as_ref().unwrap().body, "first line\n\nthird");
}

#[test]
fn draft_parser_restores_headers_and_body_without_html() {
    let original = crate::model::OutgoingMessage {
        from: "Sender <sender@example.org>".into(),
        to: "\"Jasmeet (Jazz) Bhatia\" <jazz@example.org>".into(),
        cc: "Another <cc@example.org>".into(),
        bcc: "Blind <bcc@example.org>".into(),
        subject: "Continue later".into(),
        body: "Hello draft 🌎".into(),
        html_body: None,
        attachments: vec![],
        forwarded_raw: None,
        custom_headers: vec![],
        in_reply_to: None,
        references: vec![],
    };
    let raw = crate::outgoing::build_draft(&original, &original.from).unwrap();
    let draft = Composer::from_server_draft(crate::model::MessageId("uid:1".into()), raw).unwrap();
    assert_eq!(draft.subject, "Continue later");
    assert_eq!(draft.body.trim(), "Hello draft 🌎");
    assert!(crate::outgoing::validate_recipients(&draft.to, &draft.cc, &draft.bcc).is_ok());
    assert!(draft.draft_raw.is_none());
}

#[test]
fn composer_field_switch_keeps_labels_modal_and_exits_visual() {
    let mut composer = Composer::new();
    composer.to = "person@example.com".to_owned();
    composer.switch_field(ComposeField::To);
    composer.mode = ComposeMode::Visual;
    composer.visual_anchor = Some(0);

    composer.switch_field(ComposeField::Cc);
    assert_eq!(composer.field, ComposeField::Cc);
    assert_eq!(composer.mode, ComposeMode::Normal);
    assert_eq!(composer.visual_anchor, None);
    assert_eq!(composer.cursor, 0);
}

#[test]
fn normal_header_jk_switch_fields_without_changing_body_motions() {
    let mut composer = Composer::new();
    composer.mode = ComposeMode::Normal;
    assert!(composer.move_header_field(true, 1));
    assert_eq!(composer.field, ComposeField::Cc);
    assert!(composer.move_header_field(true, 3));
    assert_eq!(composer.field, ComposeField::Body);
    assert!(!composer.move_header_field(false, 1));
    composer.switch_field(ComposeField::To);
    assert!(composer.move_header_field(false, 3));
    assert_eq!(composer.field, ComposeField::To);
    composer.mode = ComposeMode::Insert;
    assert!(!composer.move_header_field(true, 1));
    assert_eq!(composer.field, ComposeField::To);
}

#[test]
fn delete_review_scroll_advances_one_row_per_frame() {
    let mut review = super::ReviewScroll::default();
    review.queue(80, super::SMOOTH_SCROLL_ROWS);
    assert!(review.active());
    assert_eq!(review.position, 0);
    review.advance();
    assert_eq!(review.position, 1);
    for _ in 1..22 {
        review.advance();
    }
    assert_eq!(review.position, 22);
    assert!(!review.active());
    review.queue(80, -super::SMOOTH_SCROLL_ROWS);
    for _ in 0..22 {
        review.advance();
    }
    assert_eq!(review.position, 0);
    assert!(!review.active());
}

#[test]
fn detach_confirmation_can_restore_multiple_attachments() {
    use std::path::PathBuf;
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = super::Composer::new();
    composer.attachment_paths = ["first.png", "second.pdf", "third.txt"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    composer.attachment_manager_open = true;
    app.composer = Some(composer);
    app.detach_confirmation = Some(super::DetachConfirmation {
        paths: vec![PathBuf::from("first.png"), PathBuf::from("third.txt")],
        review: super::ReviewScroll::default(),
    });
    app.handle_detach_confirmation_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('y'),
        crossterm::event::KeyModifiers::NONE,
    ));
    let composer = app.composer.as_mut().unwrap();
    assert_eq!(composer.attachment_paths, vec![PathBuf::from("second.pdf")]);
    composer.undo_managed_attachment();
    composer.undo_managed_attachment();
    assert_eq!(
        composer.attachment_paths,
        vec![
            PathBuf::from("first.png"),
            PathBuf::from("second.pdf"),
            PathBuf::from("third.txt")
        ]
    );
}

#[test]
fn attachment_manager_detach_can_be_undone_in_original_order() {
    let mut composer = Composer::new();
    let a = PathBuf::from("/tmp/a.txt");
    let b = PathBuf::from("/other/place/b.txt");
    let c = PathBuf::from("/tmp/c.txt");
    composer.attachment_paths = vec![a.clone(), b.clone(), c.clone()];
    composer.attachment_manager_selected = 1;
    assert_eq!(composer.remove_managed_attachment(), Some(b.clone()));
    assert_eq!(composer.attachment_paths, vec![a.clone(), c.clone()]);
    assert_eq!(composer.undo_managed_attachment(), Some(b.clone()));
    assert_eq!(composer.attachment_paths, vec![a, b, c]);
    assert_eq!(composer.attachment_manager_selected, 1);
    assert_eq!(composer.undo_managed_attachment(), None);
}

#[test]
fn legacy_attachment_manager_detach_can_be_undone() {
    let mut composer = Composer::new();
    composer.attachments = "/tmp/old-a.txt;/tmp/old-b.txt".to_owned();
    composer.attachment_manager_selected = 0;
    assert_eq!(
        composer.remove_managed_attachment(),
        Some(PathBuf::from("/tmp/old-a.txt"))
    );
    assert_eq!(composer.attachment_count(), 1);
    assert_eq!(
        composer.undo_managed_attachment(),
        Some(PathBuf::from("/tmp/old-a.txt"))
    );
    assert_eq!(composer.attachments, "/tmp/old-a.txt;/tmp/old-b.txt");
}

#[test]
fn closing_filled_composer_requires_explicit_draft_choice() {
    let mut composer = Composer::new();
    assert!(!composer.has_unsent_content());
    composer.to = "someone@example.org".to_owned();
    assert!(composer.has_unsent_content());
    composer.to.clear();
    composer
        .attachment_paths
        .push("/tmp/some-attachment.pdf".into());
    assert!(composer.has_unsent_content());
    composer.exit_prompt = true;
    let restored: Composer =
        serde_json::from_slice(&serde_json::to_vec(&composer).unwrap()).unwrap();
    assert!(!restored.exit_prompt);
}

#[test]
fn smooth_picker_scroll_only_refreshes_preview_at_destination() {
    let temp = tempfile::tempdir().unwrap();
    for index in 0..30 {
        std::fs::write(
            temp.path().join(format!("file-{index:02}.txt")),
            format!("file content {index}"),
        )
        .unwrap();
    }
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    let first = match &picker.preview {
        super::ComposeFilePreview::Text { lines, .. } => lines.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    picker.queue_smooth_scroll(SMOOTH_SCROLL_ROWS);
    assert_eq!(picker.smooth_target, Some(SMOOTH_SCROLL_ROWS as usize));
    // Preview I/O is deferred through every intermediate animation frame.
    for _ in 0..(SMOOTH_SCROLL_ROWS as usize - 1) {
        picker.advance_smooth_scroll();
        assert!(picker.smooth_target.is_some());
        assert!(matches!(&picker.preview,
            super::ComposeFilePreview::Text { lines, .. } if lines == &first));
    }
    picker.advance_smooth_scroll();
    assert_eq!(picker.selected, SMOOTH_SCROLL_ROWS as usize);
    assert!(picker.smooth_target.is_none());
    assert!(matches!(&picker.preview,
        super::ComposeFilePreview::Text { lines, .. } if lines != &first));
}

#[test]
fn picker_has_parent_and_file_preview_and_count_navigation() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("alpha")).unwrap();
    std::fs::write(temp.path().join("hello.txt"), b"hello from jerc").unwrap();
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    let index = picker
        .entries
        .iter()
        .position(|entry| entry.name == "hello.txt")
        .unwrap();
    picker.move_selection(index as isize);
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Text { .. }
    ));
    assert!(!picker.parent_entries.is_empty());
    let mut composer = Composer::new();
    composer.file_picker = Some(picker);
    composer
        .file_picker_key(crossterm::event::KeyCode::Char('g'))
        .unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Char('g'))
        .unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 0);
    composer
        .file_picker_key(crossterm::event::KeyCode::Char('G'))
        .unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, index);
}

#[test]
fn send_review_can_prepare_rich_preview_without_an_html_alternative() {
    let mut composer = Composer::new();
    composer.to = "friend@example.com".to_owned();
    composer.body = "Hello <tag> & friends!\nhttps://example.org\n\tindented".to_owned();
    let original = composer.body.clone();
    composer.prepare_send_preview().unwrap();
    assert!(composer.confirm_send);
    assert_eq!(composer.send_preview.mode, SendPreviewMode::Plain);
    assert!(composer.outgoing_html_preview().unwrap().is_none());
    let html = composer.plain_review_html();
    assert!(composer.send_preview.document.html_source.is_none());
    assert!(html.contains("&lt;tag&gt; &amp; friends!"));
    assert!(html.contains("<a href=\"https://example.org\">"));
    let rich = composer.plain_review_lines();
    let text = rich
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text, original.replace('\t', super::COMPOSE_TAB_SPACES));
    assert!(
        rich.iter()
            .flat_map(|line| &line.spans)
            .any(|span| { span.style.link.as_deref() == Some("https://example.org") })
    );
    assert_eq!(composer.outgoing_plain_body(), original);
    assert_eq!(composer.send_preview.navigation.row, 0);
    composer.close_send_preview();
    assert!(!composer.confirm_send);
    assert!(composer.send_preview.document.html_source.is_none());
    assert!(composer.send_preview.layout.rows.is_empty());
    assert_eq!(composer.body, original);
}

#[test]
fn compose_tabs_skip_file_paths_and_advanced_headers() {
    assert_eq!(ComposeField::Subject.next(), ComposeField::Body);
    assert_eq!(ComposeField::Body.previous(), ComposeField::Subject);
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Subject);
    composer.toggle_advanced_headers();
    assert_eq!(composer.field, ComposeField::Headers);
    composer.headers = "Reply-To: team@example.com".to_owned();
    composer.toggle_advanced_headers();
    assert_eq!(composer.field, ComposeField::Subject);
    assert_eq!(composer.headers, "Reply-To: team@example.com");
}

#[test]
fn picker_handles_semicolon_names_and_restores_selected_files() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("report;v2.txt"), b"attachment test").unwrap();
    std::fs::create_dir(temp.path().join("folder")).unwrap();
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    assert!(picker.entries[0].is_directory);
    let file_index = picker
        .entries
        .iter()
        .position(|entry| entry.name == "report;v2.txt")
        .unwrap();
    picker.selected = file_index;
    let mut composer = Composer::new();
    composer.file_picker = Some(picker);
    composer
        .file_picker_key(crossterm::event::KeyCode::Char(' '))
        .unwrap();
    assert_eq!(composer.attachment_count(), 1);
    let loaded = super::load_compose_attachments("", &composer.attachment_paths).unwrap();
    assert_eq!(loaded[0].filename, "report;v2.txt");
    assert_eq!(loaded[0].data.as_slice(), b"attachment test");
    // Space on the final file does not jump back to the previous item.
    composer.file_picker.as_mut().unwrap().selected = file_index;
    composer
        .file_picker_key(crossterm::event::KeyCode::Char(' '))
        .unwrap();
    assert_eq!(composer.attachment_count(), 0);
}

#[test]
fn picker_visual_range_attaches_files_after_count_motion() {
    let temp = tempfile::tempdir().unwrap();
    for index in 0..7 {
        std::fs::write(temp.path().join(format!("{index}.txt")), b"hi").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('5')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 5);
    assert_eq!(
        composer.file_picker.as_ref().unwrap().visual_anchor,
        Some(0)
    );
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 6);
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );
    // Re-selecting the same range does not add duplicates.
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('5')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 6);
}

#[test]
fn picker_space_advances_and_stays_at_end_and_search_help_is_local() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(temp.path().join(name), b"ok").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 1);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 2);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 2);
    assert_eq!(composer.attachment_count(), 3);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 2);
    assert_eq!(composer.attachment_count(), 2);
    composer.file_picker_key(key('?')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    assert!(composer.file_picker.as_ref().unwrap().help_visible);
    assert_eq!(composer.file_picker.as_ref().unwrap().help_query, "v");
    composer
        .file_picker_key(crossterm::event::KeyCode::Esc)
        .unwrap();
    assert!(!composer.file_picker.as_ref().unwrap().help_visible);
    composer.file_picker_key(key('v')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Esc)
        .unwrap();
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );
}

#[test]
fn picker_slash_search_accepts_current_match_and_tab_opens_folder() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["photos-2025", "photos-2026", "notes"] {
        std::fs::create_dir(temp.path().join(name)).unwrap();
    }
    std::fs::write(temp.path().join("photos.txt"), b"hello").unwrap();
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key('/')).unwrap();
    for ch in "photos".chars() {
        composer.file_picker_key(key(ch)).unwrap();
    }
    let picker = composer.file_picker.as_ref().unwrap();
    assert_eq!(picker.search_matches().len(), 2); // folder results take precedence
    assert_eq!(picker.entries[picker.selected].name, "photos-2025");
    composer
        .file_picker_key(crossterm::event::KeyCode::Down)
        .unwrap();
    let picker = composer.file_picker.as_ref().unwrap();
    assert_eq!(picker.entries[picker.selected].name, "photos-2026");
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    let picker = composer.file_picker.as_ref().unwrap();
    assert_eq!(picker.entries[picker.selected].name, "photos-2026");
    assert!(picker.search_query.is_none());
    // Enter should return to normal motion, so l opens the highlighted folder.
    composer.file_picker_key(key('l')).unwrap();
    let picker = composer.file_picker.as_ref().unwrap();
    assert!(picker.directory.ends_with("photos-2026"));
    composer.file_picker_key(key('/')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Esc)
        .unwrap();
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .search_query
            .is_none()
    );
    assert!(composer.file_picker.is_some());
}

#[test]
fn picker_visual_x_detaches_multiple_files_without_touching_others() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(temp.path().join(name), b"ok").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 3);
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key('x')).unwrap();
    assert_eq!(composer.attachment_count(), 1);
    assert_eq!(composer.attachment_paths[0].file_name().unwrap(), "c.txt");
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );
}

#[test]
fn picker_visual_space_detaches_only_when_every_file_is_attached() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("0folder")).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(temp.path().join(name), b"hello").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    assert!(composer.file_picker.as_ref().unwrap().entries[0].is_directory);
    // Attach a and b while selecting a directory too (which must be ignored).
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 2);
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.attachment_count(), 0); // folder is ignored
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );

    // A mixed range should attach the missing file without detaching an
    // already attached file.
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.attachment_count(), 1); // a.txt only
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.attachment_count(), 2); // a.txt and b.txt
    assert!(composer.attachment_paths.iter().all(|path| path.is_file()));
}

#[test]
fn picker_pdf_previews_are_deferred_and_stale_results_are_cached_not_displayed() {
    let temp = tempfile::tempdir().unwrap();
    let pdf = temp.path().join("a.pdf");
    let text = temp.path().join("b.txt");
    std::fs::write(&pdf, b"%PDF-1.4\n").unwrap();
    std::fs::write(&text, b"text file").unwrap();
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Loading(_)
    ));
    assert!(picker.pdf_preview_due.is_some());
    // Navigate away before the debounce expires: no converter was started.
    picker.move_selection(1);
    assert!(picker.pdf_preview_due.is_none());
    assert!(picker.pdf_preview_inflight.is_empty());
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Text { .. }
    ));
    // Pretend an earlier conversion completed while the selection changed.
    picker.pdf_preview_inflight.insert(pdf.clone());
    picker
        .pdf_preview_results
        .lock()
        .unwrap()
        .push_back((pdf.clone(), Ok(vec![7, 8, 9])));
    picker.advance_pdf_preview();
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Text { .. }
    ));
    assert!(picker.pdf_preview_inflight.is_empty());
    picker.move_selection(-1);
    assert!(
        matches!(picker.preview, super::ComposeFilePreview::Image(ref bytes) if bytes == &[7, 8, 9])
    );
    assert!(picker.pdf_preview_due.is_none());
}

#[test]
fn manage_attachments_removes_files_from_unrelated_directories() {
    let mut composer = Composer::new();
    let first = std::path::PathBuf::from("/tmp/one/first.txt");
    let second = std::path::PathBuf::from("/home/example/elsewhere/second.txt");
    composer.attachment_paths = vec![first, second.clone()];
    composer.attachment_manager_selected = 0;
    assert_eq!(
        composer
            .remove_managed_attachment()
            .unwrap()
            .file_name()
            .unwrap(),
        "first.txt"
    );
    assert_eq!(composer.attachment_paths, vec![second]);
    assert_eq!(composer.attachment_manager_selected, 0);
    composer.attachments = "/tmp/legacy/old.txt".to_owned();
    composer.attachment_manager_selected = 1;
    assert_eq!(
        composer
            .remove_managed_attachment()
            .unwrap()
            .file_name()
            .unwrap(),
        "old.txt"
    );
    assert_eq!(composer.attachment_count(), 1);
}

#[test]
fn picker_recognizes_image_files_for_terminal_preview() {
    let temp = tempfile::tempdir().unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(temp.path().join("photo.png"), png.into_inner()).unwrap();
    let picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    match &picker.preview {
        super::ComposeFilePreview::Image(bytes) => {
            assert!(image::load_from_memory(bytes).is_ok())
        }
        preview => panic!("expected a decodable image, got {preview:?}"),
    }
    assert!(super::compose_image_extension(&temp.path().join("a.WEBP")));
}

#[test]
fn picker_detects_known_source_file_mime_types() {
    let temp = tempfile::tempdir().unwrap();
    for (name, expected) in [
        ("Cargo.toml", "application/toml"),
        ("Cargo.lock", "text/plain"),
        ("lib.rs", "text/plain"),
        ("sample.json", "application/json"),
        ("LICENSE", "text/plain"),
    ] {
        let path = temp.path().join(name);
        std::fs::write(&path, "content").unwrap();
        assert_eq!(
            super::load_compose_file(&path).unwrap().content_type,
            expected
        );
    }
}

#[test]
fn picker_attached_files_are_encoded_as_mime_parts() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("hello.txt");
    std::fs::write(&file, b"hello attachment content").unwrap();
    let files = super::load_compose_attachments("", &[file]).unwrap();
    let message = crate::model::OutgoingMessage {
        from: "sender@example.com".to_owned(),
        to: "receiver@example.com".to_owned(),
        cc: String::new(),
        bcc: String::new(),
        subject: "attachment smoke test".to_owned(),
        body: "See the attachment".to_owned(),
        html_body: None,
        attachments: files,
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        forwarded_raw: None,
    };
    let raw = crate::outgoing::build_outgoing(&message, "sender@example.com")
        .unwrap()
        .formatted();
    let wire = String::from_utf8_lossy(&raw);
    assert!(wire.contains("multipart/mixed"));
    assert!(wire.contains("hello.txt"));
    assert!(wire.contains("Content-Disposition: attachment"));
}

#[test]
fn compose_selected_file_paths_survive_postponed_draft_encoding() {
    let mut composer = Composer::new();
    composer
        .attachment_paths
        .push(std::path::PathBuf::from("/tmp/a file.pdf"));
    let bytes = serde_json::to_vec(&composer).unwrap();
    let restored: Composer = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored.attachment_paths, composer.attachment_paths);
    assert!(restored.file_picker.is_none());
    assert!(!restored.advanced_headers_open);
}

#[test]
fn composer_normal_line_motions_follow_body_lines() {
    let mut composer = Composer::new();
    composer.body = "one\ntwo\nthree".to_owned();
    composer.switch_field(ComposeField::Body);
    composer.cursor = 6;
    assert_eq!(composer.line_start(), 4);
    assert_eq!(composer.line_end(), 7);
    composer.open_line_below();
    assert_eq!(composer.body, "one\ntwo\n\nthree");
    assert_eq!(composer.cursor, 8);
}

#[test]
fn composer_visual_range_tracks_character_indices() {
    let mut composer = Composer::new();
    composer.body = "héllo".to_owned();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Visual;
    composer.visual_anchor = Some(1);
    composer.cursor = 4;
    assert_eq!(composer.visual_range(), Some((1, 5)));
    composer.delete_range(1, 5);
    assert_eq!(composer.body, "h");
}

#[test]
fn compose_vim_word_motions_and_undo_redo_are_consistent() {
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "first second".to_owned();
    composer.cursor = 0;
    assert!(composer.apply_motion(crossterm::event::KeyCode::Char('w'), 1));
    assert_eq!(composer.cursor, 6);
    composer.insert_char('X');
    assert_eq!(composer.body, "first Xsecond");
    composer.undo_edit(false);
    assert_eq!(composer.body, "first second");
    composer.undo_edit(true);
    assert_eq!(composer.body, "first Xsecond");
}

#[test]
fn compose_inner_text_objects_choose_the_inner_enclosing_delimiter() {
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "call(foo[bar])".to_owned();
    composer.cursor = 10;
    composer.select_inner_object('[');
    assert_eq!(composer.mode, ComposeMode::Visual);
    assert_eq!(composer.visual_range(), Some((9, 12)));
    composer.mode = ComposeMode::Normal;
    composer.cursor = 10;
    composer.select_inner_object('(');
    assert_eq!(composer.visual_range(), Some((5, 13)));
}

#[test]
fn compose_find_char_never_crosses_into_the_next_line() {
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "first line\nsecond line x".to_owned();
    composer.cursor = 0;
    composer.find_char('x', true, 1);
    assert_eq!(composer.cursor, 0);
    composer.cursor = composer.body.chars().count();
    composer.find_char('s', false, 1);
    assert_eq!(composer.cursor, "first line\n".chars().count());
}

#[test]
fn compose_visual_linewise_range_covers_the_newline() {
    let mut composer = Composer::new();
    composer.body = "one\ntwo\nthree".to_owned();
    composer.switch_field(ComposeField::Body);
    composer.cursor = 5;
    composer.visual_anchor = Some(5);
    composer.visual_linewise = true;
    composer.mode = ComposeMode::Visual;
    assert_eq!(composer.visual_range(), Some((4, 8)));
}

#[test]
fn compose_help_search_uses_its_own_keymap() {
    let mut composer = Composer::new();
    composer.help_query = "attachment".to_owned();
    let matches = composer.compose_help_matches();
    assert!(!matches.is_empty());
    assert!(matches.iter().all(|&index| {
        super::super::input::COMPOSE_HELP_ENTRIES[index]
            .description
            .contains("attachment")
    }));
}

#[test]
fn reader_inner_text_objects_support_quotes_and_brackets() {
    assert_eq!(
        inner_text_object_range(r#"say "hello" now"#, 6, '"'),
        Some((5, 9))
    );
    assert_eq!(
        inner_text_object_range("call(foo[bar])", 9, ']'),
        Some((9, 11))
    );
    assert_eq!(
        inner_text_object_range("call(foo[bar])", 9, ')'),
        Some((5, 12))
    );
    assert_eq!(inner_text_object_range("'{value}'", 4, '\''), Some((1, 7)));
}

#[test]
fn reader_selection_yanks_exact_character_range() {
    let selection = ReaderSelection {
        start: ReaderPosition { line: 0, column: 2 },
        end: ReaderPosition { line: 1, column: 2 },
    };
    assert_eq!(
        reader_selection_text("abcdef\nghijkl", selection),
        "cdef\nghi"
    );
}

#[test]
fn reader_linewise_selection_yanks_complete_lines() {
    let selection = ReaderSelection {
        start: ReaderPosition { line: 0, column: 0 },
        end: ReaderPosition {
            line: 1,
            column: usize::MAX,
        },
    };
    assert_eq!(
        reader_selection_text("abcdef\nghijkl\nmnop", selection),
        "abcdef\nghijkl"
    );
    assert_eq!(selection.columns_for_line(0, 6), Some((0, 5)));
    assert_eq!(selection.columns_for_line(1, 6), Some((0, 5)));
}

#[test]
fn reader_word_motions_cross_lines() {
    let text = "one two\n\nthree";
    assert_eq!(
        reader_word_target(text, 0, 0, ReaderWordMotion::NextStart),
        Some(ReaderPosition { line: 0, column: 4 })
    );
    assert_eq!(
        reader_word_target(text, 0, 4, ReaderWordMotion::NextStart),
        Some(ReaderPosition { line: 2, column: 0 })
    );
    assert_eq!(
        reader_word_target(text, 2, 2, ReaderWordMotion::PreviousStart),
        Some(ReaderPosition { line: 2, column: 0 })
    );
}

#[test]
fn reader_images_treat_html_dimensions_as_css_pixels_for_hidpi_assets() {
    // A typical 2x email logo should use its full backing bitmap instead of
    // being rendered at half-size just because HTML declares the CSS size.
    assert_eq!(
        reader_image_target_size((148, 48), (Some(74), Some(24)), (8, 16), (120, 40),),
        Size::new(19, 3)
    );

    // A genuine 1x asset is still capped at native size and never upscaled.
    assert_eq!(
        reader_image_target_size((74, 24), (Some(300), Some(100)), (8, 16), (120, 40),),
        Size::new(10, 2)
    );
}

#[test]
fn reader_images_use_full_reader_bounds_instead_of_legacy_caps() {
    assert_eq!(
        reader_image_target_size((1200, 600), (None, None), (8, 16), (120, 40),),
        Size::new(120, 38)
    );
    assert_eq!(
        reader_image_target_size((2400, 1600), (None, None), (8, 16), (90, 30),),
        Size::new(90, 30)
    );
}

#[test]
fn reader_url_lookup_uses_the_token_under_the_cursor() {
    let line = "first https://example.com/a then https://example.net/b.";
    assert_eq!(
        url_at_cursor(line, 9).as_deref(),
        Some("https://example.com/a")
    );
    assert_eq!(
        url_at_cursor(line, 40).as_deref(),
        Some("https://example.net/b")
    );
    assert_eq!(url_at_cursor(line, 0), None);
}

#[test]
fn quoted_reply_attribution_matches_expected_shape() {
    let message = MessageSummary {
        headers: std::sync::Arc::new(crate::model::MessageHeaders {
            id: MessageId("reply".into()),
            thread_id: None,
            message_id: Some("message@example.com".into()),
            in_reply_to: None,
            references: Vec::new().into(),
            from_name: "Takashi Iwai".into(),
            from_address: "tiwai@suse.de".into(),
            to: String::new(),
            cc: String::new(),
            bcc: String::new(),
            subject: "Re: test".into(),
            timestamp: 1_792_662_534,
            date_label: String::new().into(),
            size: 0,
            has_attachment_hint: false,
            attachment_names_hint: Vec::new().into(),
        }),
        flags: MessageFlags::empty(),
    };
    let attribution = reply_attribution(&message);
    assert!(attribution.starts_with("On "));
    assert!(attribution.contains(", Takashi Iwai wrote:"));
    assert!(!attribution.contains("previous message"));
}

#[test]
fn forwarded_message_contains_gmail_attribution_and_original_recipient() {
    let raw = b"From: Yuzu Keycaps <contact@example.org>\r\nTo: Person <person@example.net>\r\nCc: Friend <friend@example.net>\r\nDate: Fri, 23 Oct 2026 14:02:00 -0700\r\nSubject: Ends Saturday\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nA great deal";
    let message = crate::mail::parse_summary(
        MessageId("forward".into()),
        raw,
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    let composer = Composer::forward(&message, raw.to_vec()).unwrap();
    assert!(
        composer
            .body
            .contains("---------- Forwarded message ---------")
    );
    assert!(composer.body.contains("To: Person <person@example.net>"));
    assert!(composer.body.contains("Cc: Friend <friend@example.net>"));
    assert!(composer.body.contains("A great deal"));
    assert!(!composer.body.contains("Bcc:"));
}

#[test]
fn account_navigation_wraps() {
    assert_eq!(offset_index(0, 3, -1), 2);
    assert_eq!(offset_index(2, 3, 1), 0);
}

#[test]
fn unrelated_worker_error_preserves_other_mutations_and_seen_requests() {
    use crate::worker::{WorkerEvent, WorkerEventKind, WorkerHandle};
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
    let seen_id = MessageId("test-seen".into());
    let account = app.account_mut().unwrap();
    account.pending_mutation_labels.insert(101, "archived");
    account.pending_mutation_labels.insert(102, "deleted");
    account.pending_seen.insert(seen_id.clone(), 103);

    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 101,
        kind: WorkerEventKind::Error("archive failed".into()),
    });
    let account = app.account().unwrap();
    assert!(!account.pending_mutation_labels.contains_key(&101));
    assert_eq!(account.pending_mutation_labels.get(&102), Some(&"deleted"));
    assert_eq!(account.pending_seen.get(&seen_id), Some(&103));

    // A late success for the failed request must not release another pending
    // request or incorrectly overwrite the failure status.
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 101,
        kind: WorkerEventKind::MutationComplete,
    });
    assert_eq!(app.account().unwrap().pending_mutation_labels.len(), 1);
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 102,
        kind: WorkerEventKind::MutationComplete,
    });
    assert!(app.account().unwrap().pending_mutation_labels.is_empty());
}

#[test]
fn seen_response_must_match_the_pending_request_id() {
    use crate::worker::{WorkerEvent, WorkerEventKind, WorkerHandle};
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
    let id = MessageId("test-seen".into());
    app.account_mut()
        .unwrap()
        .pending_seen
        .insert(id.clone(), 203);

    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 202,
        kind: WorkerEventKind::SeenChanged {
            id: id.clone(),
            seen: true,
        },
    });
    assert_eq!(app.account().unwrap().pending_seen.get(&id), Some(&203));
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 203,
        kind: WorkerEventKind::SeenChanged {
            id: id.clone(),
            seen: true,
        },
    });
    assert!(!app.account().unwrap().pending_seen.contains_key(&id));
}

// Pass 5: exercise the shared state paths without a live IMAP account.
fn local_account_fixture() -> (tempfile::TempDir, super::App) {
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
    (root, super::App::new(&config, vec![worker]))
}

// Use an unverified cached IMAP generation to test deterministic optimistic
// flags and journal entries without a worker racing the UI assertions.
fn bulk_seen_fixture() -> (tempfile::TempDir, super::App) {
    use crate::model::{Mailbox, MailboxRole};
    let (root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.threading_enabled = false;
    account.local_thread_view = None;
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(100));
    account.unverified_mailboxes.insert("INBOX".into());
    for index in 1..=5 {
        let raw = format!("From: Test <test@example.org>\r\nSubject: Message {index}\r\n\r\nBody");
        let mut flags = MessageFlags::empty();
        flags.set(MessageFlags::SEEN, index == 2 || index == 5);
        account.messages.push(
            crate::mail::parse_summary(
                MessageId(format!("imap-uid:100:{index}")),
                raw.as_bytes(),
                raw.len() as u64,
                flags,
            )
            .unwrap(),
        );
    }
    let mut folder = Mailbox::new("INBOX", MailboxRole::Inbox);
    folder.total = 5;
    folder.unread = 3;
    folder.counts_known = true;
    account.mailboxes = vec![folder];
    (root, app)
}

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
fn cache_invalidation_forgets_lru_but_preserves_last_known_folder_counts() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let empty = crate::cache::CachedMailbox {
        thread_messages: Vec::new(),
        messages: Vec::new(),
        bodies: std::collections::HashMap::new(),
        message_index: 0,
        message_view_offset: 0,
        next_page_offset: 0,
        has_more: false,
        identity: Some(CacheIdentity::Imap(9)),
        uid_next: Some(10),
    };
    account.remember_mailbox("Drafts".into(), empty.clone());
    account.remember_mailbox("Sent".into(), empty);
    assert_eq!(account.warm_folder_order.len(), 2);
    account.current_mailbox = Some("INBOX".into());
    let mut draft = crate::model::Mailbox::new("Drafts", crate::model::MailboxRole::Drafts);
    draft.counts_known = true;
    draft.total = 7;
    draft.unread = 3;
    account.mailboxes.push(draft);

    account.forget_cached_folder("Drafts");
    assert!(!account.mailbox_cache.contains_key("Drafts"));
    assert_eq!(
        account
            .warm_folder_order
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["Sent"]
    );
    assert!(account.mailboxes.last().unwrap().counts_known);
    account.invalidate_remote_folder("Drafts");
    let draft = account.mailboxes.last().unwrap();
    assert!(draft.counts_known);
    assert_eq!((draft.total, draft.unread), (7, 3));
    assert_eq!(account.current_mailbox.as_deref(), Some("INBOX"));
}

#[test]
fn warming_deduplicates_existing_pages_and_ignores_unused_folders() {
    use crate::model::{Mailbox, MailboxRole};
    let (_dir, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.mailboxes = vec![
        Mailbox::new("INBOX", MailboxRole::Inbox),
        Mailbox::new("Sent", MailboxRole::Sent),
        Mailbox::new("All Mail", MailboxRole::Archive),
        Mailbox::new("Custom", MailboxRole::Other),
    ];
    account.plan_mailbox_warming();
    account.plan_mailbox_warming();
    assert_eq!(
        account
            .mailbox_warm_queue
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["Sent"]
    );
    account.mailbox_warm_queue.clear();
    account.accept_warmed_mailbox(
        "Sent".into(),
        crate::model::MessagePage {
            messages: vec![],
            offset: 0,
            next_offset: 0,
            has_more: false,
        },
        Some(CacheIdentity::Imap(42)),
        None,
    );
    account.plan_mailbox_warming();
    assert!(account.mailbox_warm_queue.is_empty());
}

#[test]
fn warm_mailbox_event_caches_other_folders_without_changing_current_selection() {
    let (_dir, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.mailboxes = vec![
        crate::model::Mailbox::new("INBOX", crate::model::MailboxRole::Inbox),
        crate::model::Mailbox::new("Sent", crate::model::MailboxRole::Sent),
        crate::model::Mailbox::new("Drafts", crate::model::MailboxRole::Drafts),
        crate::model::Mailbox::new("Trash", crate::model::MailboxRole::Trash),
    ];
    account.plan_mailbox_warming();
    assert_eq!(
        account
            .mailbox_warm_queue
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["Drafts", "Sent", "Trash"]
    );
    let raw = b"From: sender@example.org\r\nSubject: warm draft\r\n\r\nbody";
    let id = MessageId("imap-uid:12:7".into());
    let summary =
        crate::mail::parse_summary(id, raw, raw.len() as u64, MessageFlags::empty()).unwrap();
    let account = app.account_mut().unwrap();
    account.mailbox_warm_request = Some((1007, "Drafts".into()));
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id: 1007,
        kind: crate::worker::WorkerEventKind::MailboxWarmed {
            name: "Drafts".into(),
            page: crate::model::MessagePage {
                messages: vec![summary],
                offset: 0,
                next_offset: 1,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(12)),
            uid_next: Some(8),
        },
    });
    let account = app.account().unwrap();
    assert_eq!(account.current_mailbox.as_deref(), Some("INBOX"));
    assert!(account.messages.is_empty());
    assert_eq!(
        account.mailbox_cache["Drafts"].messages[0].subject,
        "warm draft"
    );
    assert_eq!(
        account.cache_identities.get("Drafts"),
        Some(&CacheIdentity::Imap(12))
    );
}

#[test]
fn stale_background_folder_result_is_dropped_after_invalidation() {
    let (_dir, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.mailbox_warm_request = Some((11, "Trash".into()));
    account.forget_cached_folder("Trash");
    assert!(account.mailbox_warm_request.is_none());
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id: 11,
        kind: crate::worker::WorkerEventKind::MailboxWarmed {
            name: "Trash".into(),
            page: crate::model::MessagePage {
                messages: vec![],
                offset: 0,
                next_offset: 0,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(1)),
            uid_next: Some(2),
        },
    });
    assert!(!app.account().unwrap().mailbox_cache.contains_key("Trash"));
}

#[test]
fn persistent_and_in_memory_snapshots_share_bounded_cursor_rules() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let raw = b"From: Example <a@example.net>\r\nSubject: Test\r\n\r\nbody";
    let example = crate::mail::parse_summary(
        MessageId("one".into()),
        raw,
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    account.current_mailbox = Some("INBOX".into());
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(15));
    account.uid_nexts.insert("INBOX".into(), 600);
    account.messages = (0..405)
        .map(|i| {
            let mut item = example.clone();
            item.id = MessageId(format!("message-{i}"));
            item
        })
        .collect();
    account.message_index = 404;
    account.next_page_offset = 405;
    let snapshot = account.current_cache_snapshot().unwrap();
    assert_eq!(
        snapshot.messages.len(),
        crate::cache::MAX_MESSAGES_PER_FOLDER
    );
    assert_eq!(
        snapshot.message_index,
        crate::cache::MAX_MESSAGES_PER_FOLDER - 1
    );
    assert_eq!(
        snapshot.next_page_offset,
        crate::cache::MAX_MESSAGES_PER_FOLDER
    );
    assert!(snapshot.has_more);
    assert_eq!(snapshot.identity, Some(CacheIdentity::Imap(15)));
    assert_eq!(snapshot.uid_next, Some(600));
}

#[test]
fn persistent_snapshot_omits_rich_rows_without_discarding_live_previews() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let id = MessageId("imap-uid:17:4".into());
    let raw = b"From: Test <test@example.org>\r\nSubject: HTML\r\n\r\nHello";
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let mut body = crate::mail::parse_body(id.clone(), raw).unwrap();
    body.html_source = Some("<p>Hello</p>".into());
    body.html_lines = Some(std::sync::Arc::new(vec![crate::model::HtmlLine {
        spans: vec![crate::model::HtmlSpan {
            text: "Visible rich layout".into(),
            ..Default::default()
        }],
    }]));
    body.html_render_width = 72;
    account.current_mailbox = Some("INBOX".into());
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(17));
    account.messages = vec![message];
    account.bodies.insert(id.clone(), body);

    let live = account.current_cache_snapshot().unwrap();
    let persistent = account.persistent_cache_snapshot().unwrap();
    assert!(live.bodies[&id].html_lines.is_some());
    assert!(persistent.bodies[&id].html_lines.is_none());
    assert_eq!(persistent.bodies[&id].html_render_width, 0);
    assert!(account.bodies[&id].html_lines.is_some());
    assert_eq!(live.identity, persistent.identity);
    assert_eq!(live.messages.len(), persistent.messages.len());
}

#[test]
fn warmed_folder_refresh_moves_rich_previews_without_cloning_them() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let id = MessageId("imap-uid:42:9".into());
    let raw = b"From: Test <test@example.org>\r\nSubject: Warm\r\n\r\nHello";
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let mut body = crate::mail::parse_body(id.clone(), raw).unwrap();
    body.html_lines = Some(std::sync::Arc::new(vec![crate::model::HtmlLine {
        spans: vec![crate::model::HtmlSpan {
            text: "Preserved rich layout".repeat(1024),
            ..Default::default()
        }],
    }]));
    let cached = crate::cache::CachedMailbox {
        thread_messages: Vec::new(),
        messages: vec![message.clone()],
        bodies: std::iter::once((id.clone(), body)).collect(),
        message_index: 0,
        message_view_offset: 2,
        next_page_offset: 1,
        has_more: false,
        identity: Some(CacheIdentity::Imap(42)),
        uid_next: Some(10),
    };
    account.remember_mailbox("Drafts".into(), cached);
    let original_ptr = account.mailbox_cache["Drafts"].bodies[&id]
        .html_lines
        .as_ref()
        .unwrap()[0]
        .spans[0]
        .text
        .as_ptr();
    let page = crate::model::MessagePage {
        messages: vec![message.clone()],
        offset: 0,
        next_offset: 1,
        has_more: false,
    };
    account.accept_warmed_mailbox(
        "Drafts".into(),
        page,
        Some(CacheIdentity::Imap(42)),
        Some(11),
    );
    let refreshed = &account.mailbox_cache["Drafts"];
    assert_eq!(
        refreshed.bodies[&id].html_lines.as_ref().unwrap()[0].spans[0]
            .text
            .as_ptr(),
        original_ptr
    );
    assert_eq!(refreshed.message_view_offset, 2);
    assert_eq!(refreshed.uid_next, Some(11));

    // A server UIDVALIDITY change must still discard all old bodies.
    account.accept_warmed_mailbox(
        "Drafts".into(),
        crate::model::MessagePage {
            messages: vec![message],
            offset: 0,
            next_offset: 1,
            has_more: false,
        },
        Some(CacheIdentity::Imap(43)),
        Some(12),
    );
    assert!(account.mailbox_cache["Drafts"].bodies.is_empty());
}

#[test]
fn offline_cached_reader_queues_seen_without_sending_unverified_uid() {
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
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let raw = b"From: Test <test@example.org>\r\nSubject: Cached\r\n\r\nOffline";
    let id = MessageId("imap-uid:100:5".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let body = crate::mail::parse_body(id.clone(), raw).unwrap();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.bodies.insert(id.clone(), body);
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(100));
    account.unverified_mailboxes.insert("INBOX".into());
    super::App::mark_cached_selected_seen(account);
    assert!(account.pending_seen.is_empty());
    assert_eq!(account.deferred_seen.len(), 1);
    assert_eq!(account.deferred_seen[0].id, id);
    assert!(account.deferred_seen[0].seen);
    assert!(!account.messages[0].unread());
    // Updating a pending preference coalesces it rather than creating a
    // second potentially conflicting network request.
    assert!(account.request_seen(account.messages[0].id.clone(), false));
    assert_eq!(account.deferred_seen.len(), 1);
    assert!(!account.deferred_seen[0].seen);
    assert!(account.messages[0].unread());
    // Even if a different generation has been verified, the old UID cannot
    // be submitted to the worker.
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(101));
    account.unverified_mailboxes.remove("INBOX");
    account.pump_deferred_seen();
    assert!(account.pending_seen.is_empty());
}

#[test]
fn restoring_cached_mailbox_reapplies_pending_offline_read_flags() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let raw = b"From: Test <test@example.org>\r\nSubject: Cache\r\n\r\nOffline";
    let id = MessageId("imap-uid:19:8".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(19));
    account.unverified_mailboxes.insert("INBOX".into());
    account.deferred_seen.push(crate::cache::DeferredSeen {
        mailbox: "INBOX".into(),
        validity: 19,
        id: id.clone(),
        seen: true,
    });
    account.mailbox_cache.insert(
        "INBOX".into(),
        crate::cache::CachedMailbox {
            thread_messages: Vec::new(),
            messages: vec![message],
            bodies: std::collections::HashMap::new(),
            message_index: 0,
            message_view_offset: 0,
            next_page_offset: 1,
            has_more: false,
            identity: Some(CacheIdentity::Imap(19)),
            uid_next: Some(9),
        },
    );
    assert!(account.restore_cached_mailbox("INBOX"));
    assert_eq!(account.visible_message_indices(), vec![0]);
    assert!(!account.selected_message().unwrap().unread());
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
fn cached_rows_keep_normal_colors_and_sync_is_footer_only() {
    use crate::worker::WorkerHandle;
    use ratatui::{Terminal, backend::TestBackend};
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
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let raw = b"From: Example <example@example.org>\r\nSubject: Jerc cached reader\r\n\r\nHello";
    let message = crate::mail::parse_summary(
        MessageId("cached-uid".into()),
        raw,
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.unverified_mailboxes.insert("INBOX".into());
    account.connecting = true;
    app.sidebar_visible = false;

    let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let row = (0..100u16)
        .map(|x| buffer[(x, 1)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(
        row.contains("Jerc cached reader"),
        "mail starts at first row: {row}"
    );
    assert!(!row.contains("Cached mail"), "no cache banner: {row}");
    let subject_x = (0..100u16)
        .find(|&x| buffer[(x, 1)].symbol() == "J")
        .unwrap();
    let theme = app.theme();
    let subject_style = buffer[(subject_x, 1)].style();
    assert_eq!(
        subject_style.fg,
        theme.unread().fg,
        "mail must not be dimmed"
    );
    assert_eq!(subject_style.bg, Some(theme.popup_bg));
    let footer = (0..100u16)
        .map(|x| buffer[(x, 11)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(footer.contains("Syncing with server"), "footer: {footer}");
    assert!(footer.contains(app.sync_spinner()));

    let before = app.sync_spinner().to_owned();
    app.advance_sync_spinner();
    assert_ne!(app.sync_spinner(), before);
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
fn offline_reconnect_is_deduplicated_and_refresh_preserves_cached_mail() {
    use crate::worker::{RuntimeEvent, WorkerEventKind, WorkerHandle};
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;
    let root = tempfile::tempdir().unwrap();
    // MaildirBackend::connect requires all three standard Maildir folders.
    // A bare temporary directory is not a valid online Maildir fixture.
    for folder in ["cur", "new", "tmp"] {
        std::fs::create_dir(root.path().join(folder)).unwrap();
    }
    let (tx, rx) = sync_channel(16);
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
    app.accounts[0].current_mailbox = Some("INBOX".into());
    let raw = b"From: a@example.org\r\nSubject: Cached\r\n\r\nbody";
    let id = MessageId("cached-uid".into());
    app.accounts[0].messages.push(
        crate::mail::parse_summary(id, raw, raw.len() as u64, MessageFlags::empty()).unwrap(),
    );
    app.refresh();
    assert!(app.accounts[0].connecting);
    assert_eq!(
        app.accounts[0].messages.len(),
        1,
        "refresh cannot erase offline mail"
    );
    let pending = app.accounts[0].connect_request_id;
    app.reconnect_offline_accounts();
    assert_eq!(app.accounts[0].connect_request_id, pending);
    let RuntimeEvent::ForegroundWorker { event, .. } =
        rx.recv_timeout(Duration::from_secs(2)).unwrap()
    else {
        panic!("expected connect result");
    };
    assert_eq!(Some(event.request_id), pending);
    assert!(
        matches!(&event.kind, WorkerEventKind::Connected { .. }),
        "expected a successful Maildir connection, got {:?}",
        event.kind
    );
    app.handle_worker_event(event);
    assert!(app.accounts[0].capabilities.is_some());
    assert!(!app.accounts[0].connecting);
}

#[test]
fn transport_error_marks_account_offline_but_unrelated_error_does_not() {
    use crate::worker::{WorkerEvent, WorkerEventKind, WorkerHandle};
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;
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
    app.accounts[0].capabilities = Some(crate::model::Capabilities::MAILDIR);
    assert!(super::worker_events::is_connection_failure(
        "IMAP account is not connected"
    ));
    assert!(super::worker_events::is_connection_failure(
        "connection reset by peer"
    ));
    assert!(!super::worker_events::is_connection_failure(
        "permission denied"
    ));
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 900,
        kind: WorkerEventKind::Error("permission denied".into()),
    });
    assert!(
        app.accounts[0].capabilities.is_some(),
        "unrelated errors leave connection intact"
    );
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 901,
        kind: WorkerEventKind::Error("broken pipe".into()),
    });
    assert!(
        app.accounts[0].capabilities.is_none(),
        "broken transport requires reconnect"
    );
    let transient = super::StatusLine::temporary_error("offline", Duration::from_millis(0));
    assert!(transient.is_error && transient.expired());
}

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
        forwarded_raw: None,
    };
    let entry = QueuedSend::new(message, None, None, None).unwrap();
    let id = entry.id.clone();
    app.accounts[0].offline_notice_sends.insert(id.clone());
    app.accounts[0].outbox.push(entry);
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
                forwarded_raw: None,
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
    account.inflight_deferred_mutations.insert(42, completed_mutation);
    account.inflight_outbox.insert(43, completed_send.id.clone());

    // Keep the original durable images and deterministically fail atomic
    // replacement on every platform, independent of user privileges.
    let mutation_backup = mutation_path.with_extension("bak");
    let outbox_backup = outbox_path.with_extension("bak");
    for (path, backup) in [(&mutation_path, &mutation_backup), (&outbox_path, &outbox_backup)] {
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
    assert_eq!(app.accounts[0].deferred_mutations, vec![uncertain_mutation.clone()]);
    assert_eq!(app.accounts[0].outbox.len(), 1);
    assert_eq!(app.accounts[0].outbox[0].id, uncertain_send.id);
    assert!(app.accounts[0].inflight_deferred_mutations.is_empty());
    assert!(app.accounts[0].inflight_outbox.is_empty());
    assert!(app.all_warnings().iter().any(|warning| warning.contains("journal checkpoint failed")));
    assert!(app.all_warnings().iter().any(|warning| warning.contains("Outbox checkpoint failed")));

    // Repeated local checkpoint failure must not erase unresolved entries,
    // resurrect completed entries in memory, or enqueue a network request.
    app.retry_completed_journal_checkpoints();
    assert!(app.accounts[0].mutation_checkpoint_error.is_some());
    assert!(app.accounts[0].outbox_checkpoint_error.is_some());
    assert!(app.accounts[0].inflight_deferred_mutations.is_empty());
    assert!(app.accounts[0].inflight_outbox.is_empty());

    for (path, backup) in [(&mutation_path, &mutation_backup), (&outbox_path, &outbox_backup)] {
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
fn oauth_network_failure_before_smtp_automatically_queues_current_composer() {
    use crate::outgoing::outbox::{SendState, Store};
    use crate::worker::{WorkerEvent, WorkerEventKind, WorkerHandle};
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
    let config: crate::config::Config = toml::from_str(
        "[[accounts]]\nname = \"OfflineOAuth\"\nsource = \"maildir:///tmp/oauth-offline-test\"\noutgoing = \"sendmail:///usr/sbin/sendmail\"\nfrom = \"sender@example.org\"",
    )
    .unwrap();
    let mut app = super::App::new(&config, vec![worker]);
    let path = root.path().join("outbox.json");
    app.accounts[0].outbox_store = Some(Store::for_test(path.clone()));
    app.accounts[0].outbox.clear();
    app.accounts[0].capabilities = Some(crate::model::Capabilities::MAILDIR);
    let mut composer = Composer::new();
    composer.to = "friend@example.net".into();
    composer.subject = "Offline reconnect".into();
    composer.body = "Message retained safely".into();
    composer.sending = true;
    app.composer = Some(composer);
    app.pending_send = Some((0, 814));

    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 814,
        kind: WorkerEventKind::Error("OAuth token request failed (network/TLS error)".into()),
    });
    assert!(app.pending_send.is_none());
    assert!(app.accounts[0].capabilities.is_none());
    assert!(
        app.composer.is_none(),
        "queued composer closes only after saving"
    );
    assert_eq!(app.accounts[0].outbox.len(), 1);
    assert_eq!(app.accounts[0].outbox[0].state, SendState::Queued);
    assert_eq!(
        app.accounts[0].outbox[0].message.body,
        "Message retained safely"
    );
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(
        stored["messages"][0]["message"]["subject"].as_str(),
        Some("Offline reconnect")
    );
    assert_eq!(stored["messages"][0]["state"].as_str(), Some("Queued"));
}

#[test]
fn oauth_pre_smtp_failure_can_requeue_outbox_but_ambiguous_smtp_failure_cannot() {
    use crate::outgoing::outbox::{QueuedSend, SendState, Store};
    use crate::worker::{WorkerEvent, WorkerEventKind, WorkerHandle};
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
    let path = root.path().join("outbox.json");
    app.accounts[0].outbox_store = Some(Store::for_test(path.clone()));
    app.accounts[0].outbox.clear();
    let email = crate::model::OutgoingMessage {
        from: "sender@example.org".into(),
        to: "friend@example.net".into(),
        cc: String::new(),
        bcc: String::new(),
        subject: "Recovery".into(),
        body: "Body".into(),
        html_body: None,
        attachments: Vec::new(),
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        forwarded_raw: None,
    };
    let mut safe = QueuedSend::new(email.clone(), None, None, None).unwrap();
    safe.state = SendState::NeedsReview;
    let mut uncertain = QueuedSend::new(email, None, None, None).unwrap();
    uncertain.state = SendState::NeedsReview;
    let account = &mut app.accounts[0];
    account.inflight_outbox.insert(815, safe.id.clone());
    account.inflight_outbox.insert(816, uncertain.id.clone());
    account.outbox = vec![safe, uncertain];
    account
        .outbox_store
        .as_ref()
        .unwrap()
        .save(&account.outbox)
        .unwrap();

    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 815,
        kind: WorkerEventKind::Error("OAuth token request failed (network/TLS error)".into()),
    });
    assert_eq!(app.accounts[0].outbox[0].state, SendState::Queued);
    let persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(persisted["messages"][0]["state"].as_str(), Some("Queued"));

    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 816,
        kind: WorkerEventKind::Error("connection reset by peer after DATA".into()),
    });
    assert_eq!(app.accounts[0].outbox[1].state, SendState::NeedsReview);
    assert!(
        app.visible_warnings()
            .iter()
            .any(|warning| warning.contains("manual review"))
    );
}

#[test]
fn oauth_pre_smtp_classification_is_narrow_and_does_not_suppress_ambiguous_send_warning() {
    use super::worker_events::{is_connection_failure, is_pre_smtp_oauth_network_failure};
    assert!(is_pre_smtp_oauth_network_failure(
        "OAuth token request failed (network/TLS error)"
    ));
    assert!(is_connection_failure(
        "OAuth token request failed (network/TLS error)"
    ));
    for unsafe_error in [
        "connection reset by peer",
        "SMTP timed out after DATA",
        "OAuth token endpoint rejected request (HTTP 401)",
        "SMTP relay returned: OAuth token request failed (network/TLS error)",
    ] {
        assert!(
            !is_pre_smtp_oauth_network_failure(unsafe_error),
            "{unsafe_error}"
        );
    }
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
        forwarded_raw: None,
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
    let (keys, seen) = NoticeAcknowledgments::for_test(ack.clone()).read_state().unwrap();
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

#[test]
fn compose_soft_wrap_keeps_words_and_source_offsets() {
    let body = "alpha beta gamma\nhello 世界 again\nabcdefghijklmnop\n";
    let rows = super::compose_body_rows(body, 8);
    let chars: Vec<char> = body.chars().collect();
    let text: Vec<String> = rows
        .iter()
        .map(|row| chars[row.start..row.end].iter().collect())
        .collect();
    assert_eq!(
        text,
        [
            "alpha ", "beta ", "gamma", "hello ", "世界 ", "again", "abcdefgh", "ijklmnop", ""
        ]
    );
    assert_eq!(text[..3].concat(), "alpha beta gamma");
    assert_eq!(text[3..6].concat(), "hello 世界 again");
    assert_eq!(text[6..8].concat(), "abcdefghijklmnop");
}

#[test]
fn compose_tab_round_trip_restores_body_cursor_and_scroll() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    // An accountless App starts in the setup wizard, which owns keyboard input.
    app.setup = None;
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "αβ top\nsecond\nthird\nfourth".into();
    composer.cursor = 2;
    composer.mode = ComposeMode::Normal;
    app.composer = Some(composer);
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::To);
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::Cc);
    app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    let composer = app.composer.as_mut().unwrap();
    assert_eq!(composer.field, ComposeField::Body);
    assert_eq!(composer.cursor, 2);
    composer.cursor = 15;
    composer.body_scroll = 2;
    composer.switch_field(ComposeField::Cc);
    composer.switch_field(ComposeField::Body);
    assert_eq!(composer.cursor, 15);
    assert_eq!(composer.body_scroll, 2);
}

#[test]
fn compose_insert_tab_navigates_headers_without_editing_them() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.setup = None;
    app.contacts_autocomplete = false;
    let mut composer = Composer::new();
    composer.to = "to@example.org".into();
    composer.cc = "cc@example.org".into();
    composer.bcc = "bcc@example.org".into();
    composer.subject = "Subject".into();
    composer.body = "aβ".into();
    composer.switch_field(ComposeField::Body);
    composer.cursor = 1;
    composer.switch_field(ComposeField::To);
    composer.mode = ComposeMode::Insert;
    app.composer = Some(composer);

    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    let backtab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
    app.handle_key(tab);
    assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::Cc);
    app.handle_key(backtab);
    assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::To);
    for field in [
        ComposeField::Cc,
        ComposeField::Bcc,
        ComposeField::Subject,
        ComposeField::Body,
    ] {
        app.handle_key(tab);
        let composer = app.composer.as_ref().unwrap();
        assert_eq!(composer.field, field);
        assert_eq!(composer.mode, ComposeMode::Insert);
        if field != ComposeField::Body {
            assert_eq!(composer.cursor, composer.char_count());
        }
    }
    let composer = app.composer.as_ref().unwrap();
    assert_eq!(composer.cursor, 1);
    assert_eq!(composer.to, "to@example.org");
    assert_eq!(composer.cc, "cc@example.org");
    assert_eq!(composer.bcc, "bcc@example.org");
    assert_eq!(composer.subject, "Subject");
    assert_eq!(composer.body, "aβ");
    app.handle_key(tab);
    let composer = app.composer.as_ref().unwrap();
    assert_eq!(composer.field, ComposeField::Body);
    assert_eq!(composer.body, "a\tβ");
}

#[test]
fn compose_insert_tab_and_enter_accept_suggestions_before_field_navigation() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    for accept in [KeyCode::Tab, KeyCode::Enter] {
        let mut app = super::App::new(&config, vec![]);
        app.setup = None;
        app.contacts_autocomplete = true;
        app.contacts = crate::contacts::ContactBook::default();
        app.contacts
            .upsert("Alex", "alex@example.org", true)
            .unwrap();
        let mut composer = Composer::new();
        composer.to = "Alex".into();
        composer.switch_field(ComposeField::To);
        composer.mode = ComposeMode::Insert;
        app.composer = Some(composer);
        assert!(!app.contact_suggestions().is_empty());

        app.handle_key(KeyEvent::new(accept, KeyModifiers::NONE));
        let composer = app.composer.as_ref().unwrap();
        assert_eq!(composer.field, ComposeField::To);
        assert_eq!(composer.mode, ComposeMode::Insert);
        assert!(composer.to.contains("alex@example.org"));
        assert!(app.contact_suggestions().is_empty());

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let composer = app.composer.as_ref().unwrap();
        assert_eq!(composer.field, ComposeField::Cc);
        assert_eq!(composer.mode, ComposeMode::Insert);
        assert!(composer.to.contains("alex@example.org"));

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::To);
    }
}

#[test]
fn compose_insert_tab_indents_body_without_switching_fields() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.setup = None;
    let mut composer = Composer::new();
    composer.switch_field(ComposeField::Body);
    composer.body = "aβ".into();
    composer.cursor = 1;
    composer.mode = ComposeMode::Insert;
    app.composer = Some(composer);
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    app.handle_key(tab);
    let composer = app.composer.as_ref().unwrap();
    assert_eq!(composer.field, ComposeField::Body);
    assert_eq!(composer.body, "a\tβ");
    assert_eq!(composer.cursor, 2);
    assert_eq!(super::compose_body_column(&composer.body, 0, 2), 5);
    let rows = super::compose_body_rows(&composer.body, 5);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].end, 2);
    assert_eq!(rows[1].start, 2);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.handle_key(tab);
    assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::To);
    app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(app.composer.as_ref().unwrap().cursor, 2);
    app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(app.composer.as_ref().unwrap().body, "aβ");
}

#[test]
fn outgoing_review_visual_yank_uses_shared_register_and_esc_does_not_send() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::text::Line;
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.setup = None;
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.body = "a😊bc\nsecond line".into();
    composer.field = ComposeField::Body;
    composer.mode = ComposeMode::Normal;
    composer.prepare_send_preview().unwrap();
    composer.send_preview.layout.rows = vec![Line::raw("a😊bc"), Line::raw("second line")];
    composer.send_preview.layout.text = composer.body.clone();
    composer.send_preview.layout.height = 8;
    composer.send_preview.navigation.column = 1;
    app.composer = Some(composer);
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(key(KeyCode::Char('v')));
    app.handle_key(key(KeyCode::Char('l')));
    assert_eq!(
        app.composer
            .as_ref()
            .unwrap()
            .preview_visual_range()
            .unwrap()
            .start
            .column,
        1
    );
    app.handle_key(key(KeyCode::Enter));
    assert!(app.composer.as_ref().unwrap().confirm_send);
    app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(app.yank_register.as_ref().unwrap().text, "😊b");
    assert!(!app.yank_register.as_ref().unwrap().linewise);
    assert!(
        app.composer
            .as_ref()
            .unwrap()
            .preview_visual_range()
            .is_none()
    );
    app.handle_key(key(KeyCode::Char('V')));
    app.handle_key(key(KeyCode::Char('j')));
    app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(
        app.yank_register.as_ref().unwrap().text,
        "a😊bc\nsecond line"
    );
    assert!(app.yank_register.as_ref().unwrap().linewise);
    app.handle_key(key(KeyCode::Char('v')));
    app.handle_key(key(KeyCode::Esc));
    assert!(app.composer.as_ref().unwrap().confirm_send);
    assert!(
        app.composer
            .as_ref()
            .unwrap()
            .preview_visual_range()
            .is_none()
    );
    app.handle_key(key(KeyCode::Esc));
    assert!(!app.composer.as_ref().unwrap().confirm_send);
    // The review never edits the draft or sends anything while selecting.
    assert_eq!(app.composer.as_ref().unwrap().body, "a😊bc\nsecond line");
}

#[test]
fn reply_html_quote_survives_background_merge_and_local_draft_recovery() {
    let raw = b"From: system <system@example.org>\r\nTo: friend@example.org\r\nSubject: Moderation\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=example\r\n\r\n--example\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nPlain [post](https://example.org/post)\r\n--example\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body><p><b>HTML_ONLY_SENTINEL</b></p></body></html>\r\n--example--\r\n";
    let id = MessageId("reply-html".into());
    let summary =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let intent = super::ComposeIntent::Reply {
        quote: true,
        audience: super::ReplyAudience::Sender,
    };
    let prepared =
        Composer::prepare_original(&summary, id.clone(), raw.to_vec(), intent, &[]).unwrap();
    let mut current = Composer::reply(&summary, None, true);
    current.original_loading = true;
    let pending = super::PendingCompose {
        account: 0,
        request_id: 1,
        message_id: id,
        intent,
        mailbox: "INBOX".into(),
        summary,
        cache_identity: None,
        cache_only: false,
        initial_body: current.body.clone(),
    };
    current.body = "My reply\n\n".into();
    super::App::merge_prepared_compose(&mut current, prepared, &pending);
    let (before, attribution, html, after) = current.reply_html_review_parts().unwrap();
    assert!(before.contains("My reply"));
    assert!(attribution.contains("wrote:"));
    assert!(html.contains("HTML_ONLY_SENTINEL"));
    assert!(after.is_empty());
    let sent_plain = current.outgoing_plain_body();
    assert!(sent_plain.contains("> Plain [post]"));
    assert!(!sent_plain.contains("HTML_ONLY_SENTINEL"));
    assert!(current.forwarded_raw.is_none());
    assert!(current.outgoing_html_preview().unwrap().is_none());
    let mut recovered: Composer =
        serde_json::from_slice(&serde_json::to_vec(&current).unwrap()).unwrap();
    assert!(recovered.reply_html_review_parts().is_some());
    recovered.body = recovered.body.replace("Plain [post]", "Edited [post]");
    assert!(recovered.reply_html_review_parts().is_none());
}

#[test]
fn reader_and_composer_visual_selection_share_actual_text_boundaries() {
    let text = "abé\n\n漢字\tend\nlast";
    let mut composer = Composer::new();
    composer.body = text.to_owned();
    composer.switch_field(ComposeField::Body);
    composer.mode = ComposeMode::Visual;
    for (anchor, cursor) in [(1, 8), (8, 1)] {
        composer.visual_anchor = Some(anchor);
        composer.cursor = cursor;
        let selection = ReaderSelection {
            start: ReaderPosition { line: 0, column: 1 },
            end: ReaderPosition { line: 2, column: 3 },
        };
        assert_eq!(selection.columns_for_line(1, 0), None);
        assert_eq!(selection.columns_for_line(2, 6), Some((0, 3)));
        assert_eq!(reader_selection_text(text, selection), "bé\n\n漢字\te");
        assert_eq!(
            composer.yank_visual().unwrap().text,
            reader_selection_text(text, selection)
        );
    }
    composer.visual_linewise = true;
    composer.visual_anchor = Some(1);
    composer.cursor = 8;
    let selection = ReaderSelection {
        start: ReaderPosition { line: 0, column: 0 },
        end: ReaderPosition {
            line: 2,
            column: usize::MAX,
        },
    };
    assert_eq!(reader_selection_text(text, selection), "abé\n\n漢字\tend");
    // Linewise editor yanks retain their existing terminating newline.
    assert_eq!(
        composer.yank_visual().unwrap().text,
        format!("{}\n", reader_selection_text(text, selection))
    );
}

#[test]
fn graphics_configuration_does_not_start_remote_image_loader() {
    let config: crate::config::Config = toml::from_str("[ui]\nremote_images = false\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let (tx, _rx) = std::sync::mpsc::sync_channel(8);
    app.configure_mail_images(ratatui_image::picker::Picker::halfblocks(), tx);
    assert!(app.image_picker.is_some());
    assert!(app.image_runtime_tx.is_some());
    assert!(app.image_loader.is_none());
}

#[test]
fn cached_preview_neoscroll_and_body_fetch_do_not_rewrite_mailbox_index() {
    use crate::worker::{WorkerEvent, WorkerEventKind};
    let (root, mut app) = local_account_fixture();
    let path = root.path().join("index.json");
    let raw = b"From: Test <test@example.org>\r\nSubject: Cached\r\n\r\nOffline";
    app.preview_split = true;
    app.focus = Focus::Messages;
    {
        let account = app.account_mut().unwrap();
        account.current_mailbox = Some("INBOX".into());
        account
            .cache_identities
            .insert("INBOX".into(), CacheIdentity::Imap(41));
        account.cache_writer = Some(crate::cache::test_cache_writer(path.clone()));
        account.threading_enabled = false;
        account.has_more = false;
        account.next_page_offset = 60;
        account.message_view_height = 10;
        let mut flags = MessageFlags::empty();
        flags.set(MessageFlags::SEEN, true);
        for uid in 1..=60 {
            let id = MessageId(format!("imap-uid:41:{uid}"));
            account.messages.push(
                crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, flags).unwrap(),
            );
            account
                .bodies
                .insert(id.clone(), crate::mail::parse_body(id, raw).unwrap());
        }
        account.persist_current_cache();
        // Flush the initial index, then reopen the real cache writer.
        drop(account.cache_writer.take());
        account.cache_writer = Some(crate::cache::test_cache_writer(path.clone()));
    }
    let original = std::fs::read(&path).unwrap();
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&path).unwrap().ino()
    };
    for target in [59, 0, 59, 0, 59, 30] {
        app.account_mut().unwrap().smooth_message_target = Some(target);
        for _ in 0..60 {
            app.advance_animation();
        }
        assert_eq!(app.account().unwrap().message_index, target);
    }
    // A selected-body completion saves the body, not a new folder index.
    let id = app
        .account()
        .unwrap()
        .selected_message()
        .unwrap()
        .id
        .clone();
    {
        let account = app.account_mut().unwrap();
        account.bodies.remove(&id);
        account.body_request_id = Some(77);
    }
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 77,
        kind: WorkerEventKind::BodyLoaded(crate::mail::parse_body(id.clone(), raw).unwrap()),
    });
    let account = app.account_mut().unwrap();
    assert!(account.bodies.contains_key(&id));
    account.persist_current_navigation();
    drop(account.cache_writer.take());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    }
    assert_eq!(
        crate::cache::read_snapshot(&path).unwrap().folders["INBOX"].message_index,
        30
    );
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
fn undo_send_cancels_before_worker_submission_and_preserves_editor() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let (_root, mut app) = local_account_fixture();
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.body = "keep this draft".into();
    composer.prepare_send_preview().unwrap();
    app.composer = Some(composer);
    app.handle_composer_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let due = app.send_grace_deadline().expect("pending send");
    assert!(app.pending_send.is_none());
    app.handle_composer_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert!(!app.commit_due_send(due));
    assert!(!app.composer.as_ref().unwrap().sending);
    assert_eq!(app.composer.as_ref().unwrap().body, "keep this draft");
    assert!(app.pending_send.is_none());
}

#[test]
fn contact_undo_and_redo_restore_favorite_and_deleted_contact() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.contacts_writable = true;
    app.contacts.entries.clear();
    app.contacts
        .upsert("Test", "test@example.org", true)
        .unwrap();
    let mut modal = crate::contacts::ContactsModal {
        matches: app.contacts.filtered(""),
        ..Default::default()
    };
    let key = |c, mods| KeyEvent::new(KeyCode::Char(c), mods);
    app.handle_contacts_modal_key(&mut modal, key('f', KeyModifiers::NONE));
    assert!(app.contacts.entries[0].favorite);
    app.handle_contacts_modal_key(&mut modal, key('u', KeyModifiers::NONE));
    assert!(!app.contacts.entries[0].favorite);
    app.handle_contacts_modal_key(&mut modal, key('y', KeyModifiers::CONTROL));
    assert!(app.contacts.entries[0].favorite);
    app.handle_contacts_modal_key(&mut modal, key('d', KeyModifiers::NONE));
    app.handle_contacts_modal_key(&mut modal, key('y', KeyModifiers::NONE));
    assert!(app.contacts.entries.is_empty());
    app.handle_contacts_modal_key(&mut modal, key('u', KeyModifiers::NONE));
    assert_eq!(app.contacts.entries.len(), 1);
    assert!(app.contacts.entries[0].favorite);
    app.handle_contacts_modal_key(&mut modal, key('y', KeyModifiers::CONTROL));
    assert!(app.contacts.entries.is_empty());
}

fn test_left_click(app: &mut super::App, x: u16, y: u16, width: u16, height: u16) {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        width,
        height,
    );
}

#[test]
fn mail_gutter_stays_blank_on_unselected_rows_when_sidebar_is_hidden() {
    use ratatui::{Terminal, backend::TestBackend};

    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.mailbox_width_percent = 20;
    app.account_mut().unwrap().messages[1].has_attachment_hint = true;
    let marked_id = app.account().unwrap().messages[2].id.clone();
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();

    for split in [false, true] {
        app.preview_split = split;
        for sidebar in [true, false, true] {
            app.sidebar_visible = sidebar;
            app.visual_anchor = None;
            app.message_marked.clear();
            app.account_mut().unwrap().message_index = 0;
            terminal
                .draw(|frame| crate::ui::draw(frame, &mut app))
                .unwrap();
            let x = if sidebar {
                crate::ui::mailbox_column_width(120, app.mailbox_width_percent)
            } else {
                0
            };
            let buffer = terminal.backend().buffer();
            // Five messages, including one attachment subtitle. Keep the
            // first cell blank on all six rows, even on the current message.
            for y in 1..=6 {
                assert_eq!(buffer[(x, y)].symbol(), " ");
            }
            if sidebar {
                assert_eq!(buffer[(x - 1, 1)].symbol(), "│");
            }

            app.visual_anchor = Some(1);
            app.account_mut().unwrap().message_index = 1;
            app.message_marked.insert(marked_id.clone());
            terminal
                .draw(|frame| crate::ui::draw(frame, &mut app))
                .unwrap();
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(x, 1)].symbol(), " ");
            for y in [2, 3] {
                assert_eq!(buffer[(x, y)].symbol(), "▍");
                assert_eq!(buffer[(x, y)].style().fg, Some(app.theme().visual));
            }
            assert_eq!(buffer[(x, 4)].symbol(), "▍");
            assert_eq!(buffer[(x, 4)].style().fg, Some(app.theme().accent));
            assert_eq!(buffer[(x, 5)].symbol(), " ");
            assert_eq!(buffer[(x, 6)].symbol(), " ");
        }
    }
}

#[test]
fn mouse_opens_message_on_attachment_subtitle_with_or_without_sidebar() {
    use ratatui::{Terminal, backend::TestBackend};
    for (sidebar, split) in [(false, false), (true, false), (true, true), (false, true)] {
        let (_root, mut app) = bulk_seen_fixture();
        app.setup = None;
        app.show_startup_warnings = false;
        app.sidebar_visible = sidebar;
        app.preview_split = split;
        app.account_mut().unwrap().messages[1].has_attachment_hint = true;
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let left = if sidebar {
            crate::ui::mailbox_column_width(120, app.mailbox_width_percent)
        } else {
            0
        };
        // The first message occupies row 1, the second occupies rows 2–3.
        test_left_click(&mut app, left + 5, 3, 120, 24);
        assert!(app.message_open);
        assert_eq!(app.account().unwrap().message_index, 1);
        assert_eq!(app.focus, Focus::Preview);
    }
}

#[test]
fn mouse_does_not_open_blank_rows_or_split_preview() {
    use ratatui::{Terminal, backend::TestBackend};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.sidebar_visible = false;
    app.preview_split = true;
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    test_left_click(&mut app, 5, 18, 100, 24);
    test_left_click(&mut app, 98, 2, 100, 24);
    assert!(!app.message_open);
    assert_eq!(app.account().unwrap().message_index, 0);
}

#[test]
fn mouse_confirmation_buttons_use_existing_mutation_and_cancel_paths() {
    use ratatui::{Terminal, backend::TestBackend};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.account_mut().unwrap().unverified_mailboxes.clear();
    let id = app.account().unwrap().messages[0].id.clone();
    let confirmation = super::MutationConfirmation {
        prompt: "Delete this email?".into(),
        items: vec![super::MailReviewItem {
            subject: "Message 1".into(),
            from_address: "test@example.org".into(),
        }],
        review: super::ReviewScroll::default(),
        source: "INBOX".into(),
        ids: vec![id],
        kind: super::MutationKind::Delete,
    };
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    for accept in [false, true] {
        app.confirmation = Some(confirmation.clone());
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let letter = if accept { "Y" } else { "N" };
        let (x, y) = (0..30u16)
            .find_map(|y| {
                (1..99u16)
                    .find(|&x| {
                        buffer[(x - 1, y)].symbol() == "["
                            && buffer[(x, y)].symbol() == letter
                            && buffer[(x + 1, y)].symbol() == "]"
                    })
                    .map(|x| (x, y))
            })
            .expect("rendered confirmation button");
        // Clicking outside the popup must not open or act on underlying mail.
        test_left_click(&mut app, 0, 1, 100, 30);
        assert!(app.confirmation.is_some());
        assert!(!app.message_open);
        test_left_click(&mut app, x, y, 100, 30);
        assert!(app.confirmation.is_none());
        assert_eq!(app.mail_undo_deadline().is_some(), accept);
        assert_eq!(
            app.account().unwrap().visible_message_indices().len(),
            if accept { 4 } else { 5 }
        );
    }
}

#[test]
fn mouse_control_click_marks_exact_rows_without_opening_or_moving() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{Terminal, backend::TestBackend};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.sidebar_visible = false;
    app.preview_split = false;
    let ids = app
        .account()
        .unwrap()
        .messages
        .iter()
        .map(|m| m.id.clone())
        .collect::<Vec<_>>();
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let click = |app: &mut super::App, row| {
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 10,
                row,
                modifiers: KeyModifiers::CONTROL,
            },
            100,
            24,
        )
    };
    click(&mut app, 2);
    click(&mut app, 4);
    assert_eq!(app.message_marked.len(), 2);
    assert!(app.message_marked.contains(&ids[1]));
    assert!(app.message_marked.contains(&ids[3]));
    assert_eq!(app.account().unwrap().message_index, 0);
    assert!(!app.message_open);
    click(&mut app, 2);
    assert_eq!(app.message_marked.len(), 1);
    assert!(app.message_marked.contains(&ids[3]));
}

#[test]
fn mouse_thread_arrow_toggles_without_entering_reader() {
    use ratatui::{Terminal, backend::TestBackend};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.sidebar_visible = false;
    app.preview_split = false;
    let account = app.account_mut().unwrap();
    account.threading_enabled = true;
    for (index, message) in account.messages.iter_mut().enumerate() {
        message.timestamp = 100 - index as i64;
    }
    account.messages[0].thread_id = Some("thread-test".into());
    account.messages[1].thread_id = Some("thread-test".into());
    for width in [100, 160] {
        let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let x = (0..width)
            .find(|&x| buffer[(x, 1)].symbol() == "▸")
            .unwrap();
        test_left_click(&mut app, x, 1, width, 24);
        assert!(app.account().unwrap().selected_inline_expanded());
        assert!(!app.message_open);
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        assert_eq!(terminal.backend().buffer()[(x, 1)].symbol(), "▾");
        test_left_click(&mut app, x, 1, width, 24);
        assert!(!app.account().unwrap().selected_inline_expanded());
        assert!(!app.message_open);
    }
}

#[test]
fn colored_flags_leave_a_blank_cell_without_moving_thread_or_subject() {
    use crate::config::FlagIconStyle;
    use crate::model::FlagColor;
    use ratatui::{Terminal, backend::TestBackend, style::Color};

    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.sidebar_visible = false;
    app.preview_split = false;
    app.flag_icon_style = FlagIconStyle::Nerd;
    let account = app.account_mut().unwrap();
    account.threading_enabled = true;
    for (index, message) in account.messages.iter_mut().enumerate() {
        message.timestamp = 100 - index as i64;
    }
    account.messages[0].thread_id = Some("thread-test".into());
    account.messages[1].thread_id = Some("thread-test".into());
    account.messages[1].has_attachment_hint = true;
    // Even a sender that fills the entire column must leave room for the icon.
    account.messages[0].from_name = "Very long sender name that exceeds the sender column".into();
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();

    for expanded in [false, true] {
        let account = app.account_mut().unwrap();
        for message in &mut account.messages {
            message.flags.set_flag_color(None);
        }
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let before = terminal.backend().buffer().clone();
        let arrow = if expanded { "▾" } else { "▸" };
        let arrow_x = (0..100)
            .find(|&x| before[(x, 1)].symbol() == arrow)
            .unwrap();
        let flag_x = arrow_x - 2;
        let account = app.account_mut().unwrap();
        for (message, color) in
            account
                .messages
                .iter_mut()
                .zip([FlagColor::Red, FlagColor::Blue, FlagColor::Green])
        {
            message.flags.set_flag_color(Some(color));
        }
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let after = terminal.backend().buffer();
        let account = app.account().unwrap();
        let mut y = 1;
        let mut flag_count = 0;
        for index in account.visible_message_indices() {
            let message = &account.messages[index];
            if index == 2 {
                // A standalone subject starts exactly at the thread-arrow column.
                assert_eq!(before[(arrow_x, y)].symbol(), "M");
            }
            let expected = match index {
                0 => Some(Color::Rgb(247, 118, 142)),
                1 => Some(Color::Rgb(122, 162, 247)),
                2 => Some(Color::Rgb(158, 206, 106)),
                _ => None,
            };
            assert_eq!(before[(flag_x, y)].symbol(), " ");
            assert_eq!(before[(flag_x + 1, y)].symbol(), " ");
            assert_eq!(after[(flag_x + 1, y)].symbol(), " ");
            if let Some(color) = expected {
                assert_eq!(after[(flag_x, y)].symbol(), "\u{F023B}");
                assert_eq!(after[(flag_x, y)].fg, color);
                assert_eq!(after[(flag_x, y)].bg, before[(flag_x, y)].bg);
                flag_count += 1;
            } else {
                assert_eq!(after[(flag_x, y)], before[(flag_x, y)]);
            }
            let height = if message.has_attachment(account.bodies.get(&message.id)) {
                2
            } else {
                1
            };
            for row in y..y + height {
                for x in 0..100 {
                    if x != flag_x || row != y {
                        assert_eq!(after[(x, row)], before[(x, row)], "cell ({x}, {row}) moved");
                    }
                }
            }
            y += height;
        }
        assert_eq!(flag_count, if expanded { 3 } else { 2 });
        assert_eq!(after[(arrow_x, 1)].symbol(), arrow);
        // The original mouse target remains clickable even on a flagged root.
        test_left_click(&mut app, arrow_x, 1, 100, 24);
        assert_eq!(app.account().unwrap().selected_inline_expanded(), !expanded);
        assert!(!app.message_open);
    }
}

#[test]
fn mouse_compose_places_cursor_and_accepts_clicked_contact() {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.setup = None;
    app.show_startup_warnings = false;
    app.contacts = crate::contacts::ContactBook::default();
    app.contacts_autocomplete = true;
    app.contacts
        .upsert("Alex One", "alex1@example.org", false)
        .unwrap();
    app.contacts
        .upsert("Alex Two", "alex2@example.org", false)
        .unwrap();
    let mut composer = Composer::new();
    composer.to = "Alex".into();
    composer.cursor = 4;
    composer.subject = "a界b".into();
    composer.body = "first\nsecond line".into();
    app.composer = Some(composer);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let area = Rect::new(0, 0, 100, 30);
    let suggestions = app.contact_suggestions();
    let wanted = suggestions[1];
    let target = (0..30)
        .flat_map(|y| (0..100).map(move |x| (x, y)))
        .find(|&(x, y)| crate::ui::contact_suggestion_mouse(&app, area, x, y) == Some(Some(wanted)))
        .unwrap();
    test_left_click(&mut app, target.0, target.1, 100, 30);
    assert!(
        app.composer
            .as_ref()
            .unwrap()
            .to
            .contains(app.contacts.entries[wanted].email.as_str())
    );
    assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::To);
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let target = (0..30)
        .flat_map(|y| (0..100).map(move |x| (x, y)))
        .find(|&(x, y)| {
            crate::ui::compose_mouse_field(&app, area, x, y) == Some((ComposeField::Subject, 2))
        })
        .unwrap();
    test_left_click(&mut app, target.0, target.1, 100, 30);
    assert_eq!(app.composer.as_ref().unwrap().field, ComposeField::Subject);
    assert_eq!(app.composer.as_ref().unwrap().cursor, 2);
    assert_eq!(app.composer.as_ref().unwrap().mode, ComposeMode::Insert);
}

#[test]
fn mouse_help_click_executes_filtered_mail_action() {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.help_visible = true;
    app.help_query = "toggle desktop notifications".into();
    app.help_selected = app.help_matches()[0];
    let old = app.new_mail_notifications_enabled;
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let area = Rect::new(0, 0, 100, 30);
    let target = (0..30)
        .flat_map(|y| (0..100).map(move |x| (x, y)))
        .find(|&(x, y)| {
            crate::ui::help_mouse_entry(
                area,
                crate::app::HELP_ENTRIES,
                &app.help_query,
                app.help_selected,
                app.help_scroll,
                x,
                y,
            )
            .is_some_and(|entry| entry.key == "n")
        })
        .unwrap();
    test_left_click(&mut app, target.0, target.1, 100, 30);
    assert!(!app.help_visible);
    assert_ne!(app.new_mail_notifications_enabled, old);
}

#[test]
fn reader_mouse_map_tracks_wrapped_literal_url_without_opening_external_app() {
    use ratatui::{Terminal, backend::TestBackend};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.message_open = true;
    app.focus = Focus::Preview;
    let account = app.account_mut().unwrap();
    account.prefer_html = false;
    let id = account.messages[0].id.clone();
    let raw = b"Subject: Test\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nThis is a long body line with a link https://example.org/long-path\r\n";
    account
        .bodies
        .insert(id.clone(), crate::mail::parse_body(id, raw).unwrap());
    let mut terminal = Terminal::new(TestBackend::new(40, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    assert!(!app.reader_mouse_links.hits.is_empty());
    let (_, row, column) = app.reader_mouse_links.hits[0];
    app.reader_navigation.row = row;
    app.reader_navigation.column = column;
    assert_eq!(
        app.link_under_reader_cursor().as_deref(),
        Some("https://example.org/long-path")
    );
}

#[test]
fn alt_h_can_hide_sidebar_and_alt_l_restores_it() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.sidebar_visible = true;
    app.mailbox_width_percent = 14;
    let config_dir = tempfile::tempdir().unwrap();
    let config_path = config_dir.path().join("config.toml");
    std::fs::write(&config_path, "[ui]\nmailbox_width_percent = 14\n").unwrap();
    app.theme_config_path = Some(config_path.clone());
    let saved_width = || {
        crate::config::Config::load_or_empty(Some(&config_path))
            .unwrap()
            .ui
            .mailbox_width_percent
    };
    let shrink = KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT);
    let grow = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::ALT);
    app.handle_key(shrink);
    assert!(app.sidebar_visible);
    assert_eq!(app.mailbox_width_percent, 12);
    app.handle_key(shrink);
    assert!(!app.sidebar_visible);
    assert_eq!(app.mailbox_width_percent, 0);
    assert!(app.panel_width_save_deadline().is_some());
    assert_eq!(saved_width(), 14);
    app.flush_panel_widths(true);
    assert!(app.panel_width_save_deadline().is_none());
    assert_eq!(saved_width(), 0);
    assert_eq!(app.focus, Focus::Messages);
    app.handle_key(shrink);
    assert!(!app.sidebar_visible);
    // Hidden sidebar must not swallow mail-list scrolling.
    let before = app.account().unwrap().message_index;
    app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 2,
            modifiers: KeyModifiers::NONE,
        },
        100,
        24,
    );
    assert_ne!(app.account().unwrap().message_index, before);
    app.handle_key(grow);
    assert!(app.sidebar_visible);
    assert_eq!(app.mailbox_width_percent, 12);
    app.handle_key(grow);
    assert_eq!(app.mailbox_width_percent, 14);
    app.flush_panel_widths(true);
    assert_eq!(saved_width(), 14);
    app.handle_command(crate::app::Command::ToggleSidebar);
    assert!(!app.sidebar_visible);
    app.flush_panel_widths(true);
    assert_eq!(saved_width(), 0);
    let config = crate::config::Config::load_or_empty(Some(&config_path)).unwrap();
    let restarted = super::App::new(&config, Vec::new());
    assert!(!restarted.sidebar_visible);
    assert_eq!(restarted.mailbox_width_percent, 0);
    assert_eq!(restarted.focus, Focus::Messages);
    app.handle_command(crate::app::Command::ToggleSidebar);
    assert!(app.sidebar_visible);
    assert_eq!(app.mailbox_width_percent, 14);
    app.flush_panel_widths(true);
    assert_eq!(saved_width(), 14);
}

#[test]
fn mouse_reader_drag_selects_wrapped_text_and_context_menu_selects_all() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    app.show_startup_warnings = false;
    app.message_open = true;
    app.focus = Focus::Preview;
    let account = app.account_mut().unwrap();
    account.prefer_html = false;
    let id = account.messages[0].id.clone();
    let raw = b"Subject: Test\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nA long line of text that wraps across the terminal width.\r\nSecond line\r\n";
    account
        .bodies
        .insert(id.clone(), crate::mail::parse_body(id, raw).unwrap());
    let mut terminal = Terminal::new(TestBackend::new(40, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let mapping = app.reader_mouse_links.text_hits.as_ptr();
    assert!(!app.reader_mouse_links.text_hits.is_empty());
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    assert_eq!(mapping, app.reader_mouse_links.text_hits.as_ptr());
    let locate = |position| {
        app.reader_mouse_links
            .text_hits
            .iter()
            .find(|(_, p)| *p == position)
            .map(|(rect, _)| (rect.x, rect.y))
            .unwrap()
    };
    let start = ReaderPosition { line: 0, column: 2 };
    let end = ReaderPosition {
        line: 0,
        column: 44,
    };
    let (x1, y1) = locate(start);
    let (x2, y2) = locate(end);
    assert!(y2 > y1);
    let send = |app: &mut super::App, kind, x, y| {
        app.handle_mouse(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            40,
            24,
        )
    };
    send(&mut app, MouseEventKind::Down(MouseButton::Left), x1, y1);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), x2, y2);
    send(&mut app, MouseEventKind::Up(MouseButton::Left), x2, y2);
    assert_eq!(
        app.reader_visual_range(),
        Some(ReaderSelection { start, end })
    );
    send(&mut app, MouseEventKind::Down(MouseButton::Right), x2, y2);
    let (menu, copy) = app.text_mouse_menu_view(Rect::new(0, 0, 40, 24)).unwrap();
    assert!(copy);
    test_left_click(&mut app, menu.x + 2, menu.y + 2, 40, 24);
    let selection = app.reader_visual_range().unwrap();
    let body = app.reader_display_text().unwrap();
    assert_eq!(
        reader_selection_text(body, selection),
        "A long line of text that wraps across the terminal width.\nSecond line"
    );
    assert!(app.text_mouse_menu_view(Rect::new(0, 0, 40, 24)).is_none());
}

#[test]
fn mouse_compose_drag_and_copy_share_visual_register() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.setup = None;
    app.show_startup_warnings = false;
    let mut composer = Composer::new();
    composer.subject = "a界bc".into();
    app.composer = Some(composer);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let viewport = Rect::new(0, 0, 100, 30);
    let locate = |cursor| {
        (0..30)
            .flat_map(|y| (0..100).map(move |x| (x, y)))
            .find(|&(x, y)| {
                crate::ui::compose_mouse_field(&app, viewport, x, y)
                    == Some((ComposeField::Subject, cursor))
            })
            .unwrap()
    };
    let (x1, y1) = locate(1);
    let (x2, y2) = locate(2);
    let send = |app: &mut super::App, kind, x, y| {
        app.handle_mouse(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            100,
            30,
        )
    };
    send(&mut app, MouseEventKind::Down(MouseButton::Left), x1, y1);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), x2, y2);
    send(&mut app, MouseEventKind::Up(MouseButton::Left), x2, y2);
    assert_eq!(app.composer.as_ref().unwrap().mode, ComposeMode::Visual);
    assert_eq!(app.composer.as_ref().unwrap().visual_range(), Some((1, 3)));
    send(&mut app, MouseEventKind::Down(MouseButton::Right), x2, y2);
    let (menu, can_copy) = app.text_mouse_menu_view(viewport).unwrap();
    assert!(can_copy);
    let foreground = app.theme().foreground;
    let normal_bg = app.theme().popup_bg;
    let hover_bg = app.theme().visual_selection_bg;
    assert_eq!(app.text_mouse_menu_hover(viewport), None);
    for row in 0..2 {
        let hover = MouseEvent {
            kind: MouseEventKind::Moved,
            column: menu.x + 2,
            row: menu.y + 1 + row,
            modifiers: KeyModifiers::NONE,
        };
        assert!(app.handle_mouse_redraw(hover, 100, 30));
        assert!(!app.handle_mouse_redraw(
            MouseEvent {
                column: menu.x + 3,
                ..hover
            },
            100,
            30
        ));
        assert_eq!(app.text_mouse_menu_hover(viewport), Some(row));
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        for item in 0..2 {
            let expected = if item == row { hover_bg } else { normal_bg };
            for x in menu.x + 1..menu.right() - 1 {
                assert_eq!(buffer[(x, menu.y + 1 + item)].bg, expected);
            }
            assert_eq!(buffer[(menu.x + 2, menu.y + 1 + item)].fg, foreground);
        }
    }
    // Leaving the menu clears its hover, without changing the selection.
    send(&mut app, MouseEventKind::Moved, menu.x, menu.y);
    assert_eq!(app.text_mouse_menu_hover(viewport), None);
    assert_eq!(app.composer.as_ref().unwrap().visual_range(), Some((1, 3)));
    test_left_click(&mut app, menu.x + 2, menu.y + 1, 100, 30);
    assert_eq!(app.yank_register.as_ref().unwrap().text, "界b");
    assert_eq!(app.composer.as_ref().unwrap().mode, ComposeMode::Normal);
    assert!(app.text_mouse_menu_view(viewport).is_none());
    // A new menu has no selection; disabled Copy cannot receive a highlight.
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    send(&mut app, MouseEventKind::Down(MouseButton::Right), x2, y2);
    let (menu, can_copy) = app.text_mouse_menu_view(viewport).unwrap();
    assert!(!can_copy);
    send(&mut app, MouseEventKind::Moved, menu.x + 2, menu.y + 1);
    assert_eq!(app.text_mouse_menu_hover(viewport), None);
    send(&mut app, MouseEventKind::Moved, menu.x + 2, menu.y + 2);
    assert_eq!(app.text_mouse_menu_hover(viewport), Some(1));
}

#[test]
fn mouse_send_review_selects_without_sending() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.setup = None;
    app.show_startup_warnings = false;
    let mut composer = Composer::new();
    composer.confirm_send = true;
    composer.body = "alpha beta\nsecond line".into();
    app.composer = Some(composer);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let viewport = Rect::new(0, 0, 100, 30);
    let locate = |column| {
        (0..30)
            .flat_map(|y| (0..100).map(move |x| (x, y)))
            .find(|&(x, y)| {
                crate::ui::send_review_mouse_position(&app, viewport, x, y)
                    == Some(ReaderPosition { line: 0, column })
            })
            .unwrap()
    };
    let (x1, y1) = locate(0);
    let (x2, y2) = locate(4);
    let send = |app: &mut super::App, kind, x, y| {
        app.handle_mouse(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            100,
            30,
        )
    };
    send(&mut app, MouseEventKind::Down(MouseButton::Left), x1, y1);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), x2, y2);
    send(&mut app, MouseEventKind::Up(MouseButton::Left), x2, y2);
    assert!(
        app.composer
            .as_ref()
            .unwrap()
            .preview_visual_range()
            .is_some()
    );
    send(&mut app, MouseEventKind::Down(MouseButton::Right), x2, y2);
    let (menu, can_copy) = app.text_mouse_menu_view(viewport).unwrap();
    assert!(can_copy);
    test_left_click(&mut app, menu.x + 2, menu.y + 1, 100, 30);
    assert_eq!(app.yank_register.as_ref().unwrap().text, "alpha");
    let composer = app.composer.as_ref().unwrap();
    assert!(composer.confirm_send);
    assert!(!composer.sending);
    assert!(app.send_grace.is_none());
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

#[test]
fn ordinary_mouse_motion_does_not_request_redraw() {
    use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
    let (_root, mut app) = bulk_seen_fixture();
    app.setup = None;
    assert!(!app.mouse_hover_active());
    assert!(!app.handle_mouse_redraw(
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: 20,
            row: 5,
            modifiers: KeyModifiers::NONE
        },
        100,
        24
    ));
}
