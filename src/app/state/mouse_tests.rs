use super::test_support::bulk_seen_fixture;
use super::*;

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
    assert!(app.send_grace_deadline().is_none());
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
