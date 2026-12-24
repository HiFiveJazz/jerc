use super::{Command, Focus, HELP_ENTRIES, command_for_key, ranked_help_matches};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn macos_shortcut_labels_keep_alt_and_option_searchable() {
    assert_eq!(super::shortcut_for_platform("Alt-c", true), "⌥c");
    assert_eq!(super::shortcut_for_platform("Alt-c", false), "Alt-c");
    assert_eq!(super::shortcut_for_platform("Ctrl-c", true), "Ctrl-c");
    for query in ["alt-c", "option-c", "⌥c"] {
        let matches = ranked_help_matches(HELP_ENTRIES, query);
        assert!(
            matches
                .iter()
                .any(|&index| HELP_ENTRIES[index].key == "Alt-c")
        );
    }
}

#[test]
fn contact_keybindings_have_fuzzy_search_and_stable_default_order() {
    use super::{CONTACT_HELP_ENTRIES, ranked_help_matches};
    let all = ranked_help_matches(CONTACT_HELP_ENTRIES, "");
    assert_eq!(all, (0..CONTACT_HELP_ENTRIES.len()).collect::<Vec<_>>());
    let fuzzy = ranked_help_matches(CONTACT_HELP_ENTRIES, "fvrt");
    assert!(
        fuzzy
            .iter()
            .any(|&i| CONTACT_HELP_ENTRIES[i].description.contains("favorite"))
    );
    assert!(fuzzy.iter().any(|&i| CONTACT_HELP_ENTRIES[i].key == "f"
        && CONTACT_HELP_ENTRIES[i].description.contains("favorite")));
    let key_match = ranked_help_matches(CONTACT_HELP_ENTRIES, "space");
    assert_eq!(CONTACT_HELP_ENTRIES[key_match[0]].key, "Space");
    assert!(ranked_help_matches(CONTACT_HELP_ENTRIES, "noMatchingShortcutXYZ").is_empty());
}

#[test]
fn mail_browser_m_marks_seen_and_u_undoes() {
    let key = |ch, modifiers| command_for_key(KeyEvent::new(KeyCode::Char(ch), modifiers));
    assert_eq!(key('m', KeyModifiers::NONE), Command::ToggleSeen);
    assert_eq!(key('u', KeyModifiers::NONE), Command::UndoMail);
    assert_eq!(key('u', KeyModifiers::CONTROL), Command::PageUp);
    assert_eq!(key('U', KeyModifiers::SHIFT), Command::None);
    assert_eq!(key('r', KeyModifiers::NONE), Command::Reply);
    assert_eq!(key('R', KeyModifiers::SHIFT), Command::ReplyQuoted);
    assert!(HELP_ENTRIES.iter().any(|entry| {
        entry.category == "Mail actions"
            && entry.key == "m"
            && entry.description == "toggle read/unread"
    }));
}

#[test]
fn space_marks_mail_without_becoming_page_down() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)),
        Command::ToggleMark
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)),
        Command::PageDown
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT)),
        Command::ToggleVisual
    );
}

#[test]
fn account_shortcuts_are_exposed() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::ALT)),
        Command::NextAccount
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT)),
        Command::PreviousAccount
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT)),
        Command::SelectAccount(0)
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT)),
        Command::SelectAccount(2)
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('9'), KeyModifiers::ALT)),
        Command::SelectAccount(8)
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE)),
        Command::None
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE)),
        Command::None
    );
}

#[test]
fn browser_focus_stays_on_messages() {
    assert_eq!(Focus::Mailboxes.next(false), Focus::Messages);
    assert_eq!(Focus::Messages.next(false), Focus::Messages);
    assert_eq!(Focus::Preview.next(false), Focus::Messages);
    assert_eq!(Focus::Messages.next(true), Focus::Preview);
}

#[test]
fn notification_sound_toggles_with_uppercase_b() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::SHIFT)),
        Command::ToggleNotificationSound
    );
}

#[test]
fn lowercase_n_toggles_desktop_notifications() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
        Command::ToggleNotifications
    );
}

#[test]
fn uppercase_n_does_not_toggle_notifications() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT)),
        Command::None
    );
}

#[test]
fn lowercase_jk_move_messages() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)),
        Command::Down
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE)),
        Command::Up
    );
}

#[test]
fn uppercase_jk_move_mailboxes() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT)),
        Command::MailboxDown
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT)),
        Command::MailboxUp
    );
}

#[test]
fn ctrl_jk_are_reserved_for_neoscroll() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
        Command::SmoothDown
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
        Command::SmoothUp
    );
}

#[test]
fn ctrl_shift_jk_scroll_mailboxes() {
    assert_eq!(
        command_for_key(KeyEvent::new(
            KeyCode::Char('J'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )),
        Command::SmoothMailboxDown
    );
    assert_eq!(
        command_for_key(KeyEvent::new(
            KeyCode::Char('K'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )),
        Command::SmoothMailboxUp
    );
}

#[test]
fn lowercase_p_toggles_unlabeled_split_preview() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)),
        Command::TogglePreviewSplit
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT)),
        Command::ApplyPatch
    );
}

#[test]
fn visual_mode_has_a_direct_key() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE)),
        Command::ToggleVisual
    );
}

#[test]
fn reader_yank_has_a_direct_key() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
        Command::Yank
    );
}

#[test]
fn help_documents_the_real_smooth_message_scroll_keys() {
    let entry = HELP_ENTRIES
        .iter()
        .find(|entry| {
            entry.category == "Navigation"
                && entry.description == "smooth scroll the message list"
        })
        .expect("help should document smooth message scrolling");
    assert_eq!(entry.key, "Ctrl-j / Ctrl-k");
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
        Command::SmoothDown
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
        Command::SmoothUp
    );
}

#[test]
fn gg_and_g_are_searchable_in_main_help() {
    assert!(
        HELP_ENTRIES
            .iter()
            .any(|entry| entry.key == "gg / G" && entry.category == "Navigation")
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT)),
        Command::Bottom
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE)),
        Command::Top
    );
}

#[test]
fn quoted_diff_mode_has_a_reader_key() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT)),
        Command::ToggleQuotedDiff
    );
}

#[test]
fn quoted_diff_toggle_is_discoverable_in_searchable_help() {
    let entry = HELP_ENTRIES
        .iter()
        .find(|entry| entry.category == "Message" && entry.key == "C / Shift-C")
        .expect("reader quote/diff toggle should appear in ? help");
    assert!(entry.description.contains("diff"));
    let matches = ranked_help_matches(HELP_ENTRIES, "Shift-C");
    assert!(matches.iter().any(|&index| HELP_ENTRIES[index] == *entry));
    let matches = ranked_help_matches(HELP_ENTRIES, "quote");
    assert!(matches.iter().any(|&index| HELP_ENTRIES[index] == *entry));
}

#[test]
fn reader_debug_export_and_html_toggle_have_non_motion_keys() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE)),
        Command::ExportRaw
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE)),
        Command::ToggleHtml
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)),
        Command::ToggleImages
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('I'), KeyModifiers::SHIFT)),
        Command::None
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT)),
        Command::OpenOriginal
    );
}

#[test]
fn mail_actions_have_direct_keys() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)),
        Command::Delete
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)),
        Command::Reply
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT)),
        Command::ReplyQuoted
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT)),
        Command::DeleteImmediate
    );
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)),
        Command::Forward
    );
}

#[test]
fn refresh_moved_off_reply_key() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)),
        Command::Refresh
    );
}

#[test]
fn help_does_not_advertise_count_combinations_as_keybindings() {
    assert!(HELP_ENTRIES.iter().all(|entry| !entry.key.contains("20j")));
}

#[test]
fn thread_shortcuts_are_discoverable_in_searchable_help() {
    let matches = ranked_help_matches(HELP_ENTRIES, "thread");
    assert!(
        matches
            .iter()
            .any(|&index| HELP_ENTRIES[index].category == "Navigation"
                && HELP_ENTRIES[index].key == "t")
    );
    assert!(
        matches
            .iter()
            .any(|&index| HELP_ENTRIES[index].category == "Navigation"
                && HELP_ENTRIES[index].key == "o")
    );
    assert!(matches.iter().any(|&index| {
        HELP_ENTRIES[index].category == "Navigation" && HELP_ENTRIES[index].key == "O"
    }));
    assert!(
        matches
            .iter()
            .any(|&index| HELP_ENTRIES[index].key == "Esc")
    );
}

#[test]
fn palette_categories_and_first_shortcuts_are_sorted_and_omit_vim_motions() {
    let keys = HELP_ENTRIES
        .iter()
        .map(|entry| {
            (
                entry.category.to_ascii_lowercase(),
                entry.key.to_ascii_lowercase(),
            )
        })
        .collect::<Vec<_>>();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
    assert!(!HELP_ENTRIES.iter().any(|entry| entry.category == "Vim"));
    assert!(!HELP_ENTRIES.iter().any(|entry| entry.key.contains("vi")));
}

#[test]
fn spam_attachment_and_theme_shortcuts_do_not_conflict() {
    let key = |ch, modifiers| command_for_key(KeyEvent::new(KeyCode::Char(ch), modifiers));
    assert_eq!(key('s', KeyModifiers::NONE), Command::ToggleSpam);
    assert_eq!(key('a', KeyModifiers::CONTROL), Command::Attachments);
    assert_eq!(key('z', KeyModifiers::NONE), Command::None);
    assert_eq!(key('t', KeyModifiers::NONE), Command::ToggleHtml);
    assert_eq!(key('T', KeyModifiers::SHIFT), Command::ToggleThemePicker);
}

#[test]
fn digits_feed_vim_count_prefix() {
    assert_eq!(
        command_for_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE)),
        Command::Digit(2)
    );
}
