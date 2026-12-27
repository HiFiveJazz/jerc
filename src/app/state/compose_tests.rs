use super::test_support::local_account_fixture;
use super::*;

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
fn reply_wrapping_setting_survives_drafts() {
    let mut composer = Composer::new();
    composer.reply_wrap = true;
    let saved = serde_json::to_value(&composer).unwrap();
    let restored: Composer = serde_json::from_value(saved).unwrap();
    assert!(restored.reply_wrap);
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

        openpgp: None,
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
            autocrypt_header: None,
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
fn undo_send_cancels_before_worker_submission_and_preserves_editor() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let (_root, mut app) = local_account_fixture();
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.body = "keep this draft".into();
    composer.prepare_send_preview().unwrap();
    app.composer = Some(composer);
    app.handle_composer_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let due = app.mail_undo_deadline().expect("pending send");
    assert_eq!(app.send_grace_deadline(), Some(due));
    assert!(app.has_waiting_mail_actions());
    assert!(app.pending_send.is_none());
    assert!(app.composer.is_none(), "undo window must not lock Compose");
    app.refresh_toasts(Instant::now());
    assert!(
        app.visible_toasts()
            .any(|toast| toast.text.contains("u to undo"))
    );
    app.handle_command(Command::Quit);
    assert!(!app.should_quit);
    // Ctrl+n resumes saved/failed drafts, not the shared pending-send undo.
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    assert!(app.composer.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert!(!app.commit_due_mail_actions(due));
    assert!(!app.has_waiting_mail_actions());
    assert!(!app.composer.as_ref().unwrap().sending);
    assert_eq!(app.composer.as_ref().unwrap().body, "keep this draft");
    assert!(app.pending_send.is_none());
}

#[test]
fn send_and_delete_follow_the_same_undo_stack_in_reverse_order() {
    let (_root, mut app) = super::test_support::bulk_seen_fixture();
    app.account_mut().unwrap().unverified_mailboxes.clear();
    let first = app.account().unwrap().messages[0].id.clone();
    let second = app.account().unwrap().messages[1].id.clone();

    app.start_mutation("INBOX".into(), vec![first], MutationKind::Delete);
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.body = "keep this draft".into();
    composer.prepare_send_preview().unwrap();
    app.composer = Some(composer);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.composer.is_none());

    app.start_mutation("INBOX".into(), vec![second], MutationKind::Delete);
    assert_eq!(
        app.account().unwrap().visible_message_indices(),
        vec![2, 3, 4]
    );

    // The newest deletion is undone first. Nothing has been submitted yet.
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert!(app.composer.is_none());
    assert!(app.send_grace_deadline().is_some());
    assert_eq!(
        app.account().unwrap().visible_message_indices(),
        vec![1, 2, 3, 4]
    );

    // A counted undo must stop when it restores the editor, rather than
    // quietly applying more mailbox undo operations behind Compose.
    app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert_eq!(app.composer.as_ref().unwrap().body, "keep this draft");
    assert!(app.send_grace_deadline().is_none());
    assert!(app.pending_send.is_none());
    assert!(app.has_waiting_mail_actions());
    assert_eq!(
        app.account().unwrap().visible_message_indices(),
        vec![1, 2, 3, 4]
    );

    // Sending again requires a fresh explicit confirmation; there is no
    // dangerous redo entry for the send itself.
    assert!(
        app.account()
            .unwrap()
            .mail_redo
            .iter()
            .all(|entry| { !matches!(entry, super::mail_undo::MailUndo::Send { .. }) })
    );
}

#[test]
fn full_pending_undo_history_never_submits_or_loses_a_confirmed_draft() {
    let (_root, mut app) = local_account_fixture();
    // Fill the bounded history with live pending actions; none may be evicted.
    for index in 0..32 {
        // Use different IDs; staging uses no network and no optimistic rows
        // when these IDs are not in the current message view.
        app.start_mutation(
            "INBOX".into(),
            vec![MessageId(format!("id-{index}"))],
            MutationKind::Delete,
        );
    }
    assert_eq!(app.account().unwrap().mail_undo.len(), 32);
    let mut composer = Composer::new();
    composer.to = "friend@example.org".into();
    composer.body = "retain me".into();
    composer.prepare_send_preview().unwrap();
    app.composer = Some(composer);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    assert!(app.pending_send.is_none());
    assert!(app.detached_send.is_none());
    assert!(app.send_grace_deadline().is_none());
    assert_eq!(app.composer.as_ref().unwrap().body, "retain me");
    assert!(app.status.is_error);
    assert_eq!(app.account().unwrap().mail_undo.len(), 32);
}

#[test]
fn attachment_reminder_ignores_quoted_and_signature_text() {
    let mut composer = Composer::new();
    composer.body = "Here is the attached document.".into();
    assert!(composer.missing_attachment_reminder());
    composer.attachment_paths.push(PathBuf::from("document.pdf"));
    assert!(!composer.missing_attachment_reminder());
    composer.attachment_paths.clear();
    composer.body = "Thanks!\n\n> Please see attached\n-- \nAttachment Department".into();
    assert!(!composer.missing_attachment_reminder());
}
