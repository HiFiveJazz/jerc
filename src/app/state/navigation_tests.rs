use super::test_support::bulk_seen_fixture;
use super::*;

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
fn mute_toggle_drops_queued_alerts_and_restores_desktop_notifications() {
    let config: crate::config::Config =
        toml::from_str("[ui]\nnew_mail_notifications = true\nnew_mail_sound_enabled = true")
            .expect("valid config");
    let mut app = super::App::new(&config, vec![]);
    app.new_mail_notices.push_back(super::NewMailNotice {
        account: "University".into(),
        count: 1,
        sender: String::new(),
        subject: "test".into(),
        excerpt: String::new(),
    });
    app.new_mail_since_launch = 3;
    app.handle_command(super::Command::ToggleNotifications);
    assert!(!app.notifications_enabled());
    assert!(app.take_new_mail_notice().is_none());
    assert!(app.new_mail_sound_enabled());
    assert_eq!(app.new_mail_count(), 0);
    app.handle_command(super::Command::ToggleNotifications);
    assert!(app.notifications_enabled());
}

#[test]
fn audio_only_toggle_preserves_queued_notices_and_arrival_count() {
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.new_mail_notices.push_back(super::NewMailNotice {
        account: "University".into(),
        count: 1,
        sender: String::new(),
        subject: "test".into(),
        excerpt: String::new(),
    });
    app.new_mail_since_launch = 1;
    assert!(app.new_mail_sound_enabled());

    app.handle_command(super::Command::ToggleNotificationSound);
    assert!(!app.new_mail_sound_enabled());
    assert!(app.notifications_enabled());
    assert_eq!(app.new_mail_count(), 1);
    assert_eq!(app.new_mail_notices.len(), 1);
    assert_eq!(app.status.text, "new-mail sound muted");
    assert_eq!(app.take_new_mail_notice().unwrap().subject, "test");

    // The master notification toggle must not reset a user's audio-only mute.
    app.handle_command(super::Command::ToggleNotifications);
    app.handle_command(super::Command::ToggleNotifications);
    assert!(!app.new_mail_sound_enabled());
    assert!(app.notifications_enabled());

    let mut reloaded = super::App::new(&config, vec![]);
    reloaded.inherit_notification_sound(&app);
    assert!(!reloaded.new_mail_sound_enabled());
    reloaded.handle_command(super::Command::ToggleNotificationSound);
    assert!(reloaded.new_mail_sound_enabled());
    assert!(reloaded.notifications_enabled());
    assert_eq!(reloaded.status.text, "new-mail sound enabled");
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
    assert_eq!(message_view_offset(80, 83, 100, 20), 80);
    assert_eq!(message_view_offset(80, 82, 100, 20), 79);

    // Likewise, moving down through the middle does not pin the cursor to
    // the bottom row; scrolling begins only inside the scrolloff guard.
    assert_eq!(message_view_offset(20, 30, 100, 20), 20);
    assert_eq!(message_view_offset(20, 36, 100, 20), 20);
    assert_eq!(message_view_offset(20, 37, 100, 20), 21);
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
fn account_navigation_wraps() {
    assert_eq!(offset_index(0, 3, -1), 2);
    assert_eq!(offset_index(2, 3, 1), 0);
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
