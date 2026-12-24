use super::*;

#[test]
fn picker_letter_shortcuts_match_colors_and_numeric_aliases() {
    for (index, (key, color)) in [
        ('r', FlagColor::Red),
        ('o', FlagColor::Orange),
        ('y', FlagColor::Yellow),
        ('g', FlagColor::Green),
        ('b', FlagColor::Blue),
        ('p', FlagColor::Purple),
        ('a', FlagColor::Gray),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(FlagColor::ALL[flag_picker_choice(key).unwrap()], color);
        assert_eq!(flag_picker_choice(key.to_ascii_uppercase()), Some(index));
        assert_eq!(
            flag_picker_choice(char::from(b'1' + index as u8)),
            Some(index)
        );
    }
    assert_eq!(flag_picker_choice('c'), Some(7));
    assert_eq!(flag_picker_choice('0'), Some(7));
    for key in ['h', 'j', 'k', 'l', '?', 'z', '8', '9'] {
        assert_eq!(flag_picker_choice(key), None);
    }
}

#[test]
fn picker_letter_keys_dispatch_immediately_without_enter() {
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = App::new(&config, vec![]);
    for key in FLAG_PICKER_SHORTCUTS {
        app.flag_picker = Some(FlagPicker {
            selected: 0,
            account: 0,
            mailbox: "INBOX".into(),
            identity: CacheIdentity::Imap(1),
            ids: vec![],
        });
        app.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL));
        assert!(app.flag_picker.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        // Applying consumes the picker even when no account is available.
        assert!(app.flag_picker.is_none(), "shortcut {key} did not apply");
    }
}

#[test]
fn picker_help_returns_to_original_selection() {
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = App::new(&config, vec![]);
    app.flag_picker = Some(FlagPicker {
        selected: 4,
        account: 0,
        mailbox: "INBOX".into(),
        identity: CacheIdentity::Imap(1),
        ids: vec![],
    });
    app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
    assert!(app.help_visible);
    assert_eq!(app.active_help_entries(), FLAG_PICKER_HELP);
    app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    assert_eq!(app.flag_picker.as_ref().unwrap().selected, 4);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.help_visible);
    assert_eq!(app.flag_picker.as_ref().unwrap().selected, 4);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.flag_picker.is_none());
}
