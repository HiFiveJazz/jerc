use super::*;

#[test]
fn cached_global_search_retains_account_folder_and_identity() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.open_global_view(true);
    assert_eq!(app.global_view.as_ref().unwrap().rows.len(), 5);
    app.global_view.as_mut().unwrap().query = String::from("message 3");
    app.refresh_global_view();
    let hits = &app.global_view.as_ref().unwrap().rows;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].mailbox, "INBOX");
    assert_eq!(hits[0].account, 0);
    assert_eq!(hits[0].generation, Some(CacheIdentity::Imap(100)));
}

#[test]
fn global_search_filters_as_you_type_and_toggles_back() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.open_global_view(false);
    assert!(app.global_view.as_ref().unwrap().editing);
    for ch in "message 3".chars() {
        app.handle_global_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(app.global_view.as_ref().unwrap().rows.len(), 1);
    app.handle_global_key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT));
    assert!(app.global_view.is_none());
    assert_eq!(app.account().unwrap().current_mailbox.as_deref(), Some("INBOX"));
}

#[test]
fn escape_leaves_global_search_without_a_second_press() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.open_global_view(false);
    app.handle_global_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.global_view.is_none());
}

#[test]
fn unified_browser_counted_movements_match_mail_navigation() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.open_global_view(true);
    app.handle_global_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
    app.handle_global_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    assert_eq!(app.global_view.as_ref().unwrap().selected, 3);
    app.handle_global_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
    app.handle_global_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(app.global_view.as_ref().unwrap().selected, 0);
}

#[test]
fn visual_selection_uses_real_global_hit_identities() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.open_global_view(true);
    for ch in ['v', '2', 'j'] {
        app.handle_global_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let view = app.global_view.as_ref().unwrap();
    let hits = view.selected_hits();
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|hit| hit.account == 0 && hit.mailbox == "INBOX"
        && hit.generation == Some(CacheIdentity::Imap(100))));
    app.handle_global_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert_eq!(app.confirmation.as_ref().unwrap().items.len(), 3);
    app.handle_global_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.confirmation.is_none());
    assert!(app.global_view.is_some());
}

#[test]
fn visual_bulk_delete_reuses_waiting_mail_undo() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.accounts[0].unverified_mailboxes.clear();
    app.accounts[0].capabilities = Some(Capabilities::IMAP_BASIC);
    app.open_global_view(true);
    for ch in ['v', '2', 'j', 'd'] {
        app.handle_global_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.handle_global_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.confirmation.is_none());
    assert_eq!(app.global_view.as_ref().unwrap().rows.len(), 2);
    assert!(app.has_waiting_mail_actions());
}

#[test]
fn aggregate_mail_rows_match_normal_attachment_dot_and_gutter_styles() {
    use ratatui::{Terminal, backend::TestBackend};
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.sidebar_visible = false;
    app.preview_split = false;
    app.visual_selection_style = crate::config::VisualSelectionStyle::Gutter;
    let message = &mut app.account_mut().unwrap().messages[0];
    message.has_attachment_hint = true;
    message.attachment_names_hint = vec!["report.pdf".to_owned()].into_boxed_slice();
    let theme = app.theme().clone();
    for inbox_only in [true, false] {
        app.open_global_view(inbox_only);
        app.global_view.as_mut().unwrap().editing = false;
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|frame| {
            crate::ui::draw(frame, &mut app);
            let buffer = frame.buffer_mut();
            let cells = &buffer.content;
            assert!(cells.iter().any(|cell| cell.symbol() == "●" && cell.fg == theme.unread));
            assert!(cells.iter().any(|cell| cell.symbol() == "⧉" && cell.fg == theme.warning));
        }).unwrap();
        {
            let view = app.global_view.as_mut().unwrap();
            view.visual_anchor = Some(0);
            view.marked.insert(2);
        }
        terminal.draw(|frame| {
            crate::ui::draw(frame, &mut app);
            let cells = &frame.buffer_mut().content;
            assert!(cells.iter().any(|cell| cell.symbol() == "▍" && cell.fg == theme.visual));
            assert!(cells.iter().any(|cell| cell.symbol() == "▍" && cell.fg == theme.accent));
        }).unwrap();
        app.close_global_view();
    }
}

#[test]
fn global_and_unified_use_the_selected_physical_message_for_preview() {
    let (_root, mut app) = super::super::test_support::bulk_seen_fixture();
    app.preview_split = false;
    for unified in [true, false] {
        app.open_global_view(unified);
        if !unified {
            app.handle_global_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        app.handle_global_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(app.preview_split);
        assert!(app.prepare_global_preview());
        let hit = &app.global_view.as_ref().unwrap().rows[0];
        assert_eq!(app.account().unwrap().selected_message().unwrap().id, hit.summary.id);
        app.handle_global_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert!(app.prepare_global_preview());
        let hit = &app.global_view.as_ref().unwrap().rows[1];
        assert_eq!(app.account().unwrap().selected_message().unwrap().id, hit.summary.id);
        app.handle_global_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(!app.preview_split);
        app.handle_global_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.global_view.is_none());
    }
}
