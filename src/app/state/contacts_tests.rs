use super::*;
use super::test_support::local_account_fixture;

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
