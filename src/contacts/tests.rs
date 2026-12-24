use super::*;
#[test]
fn autocontact_display_quotes_parenthesized_names_for_send() {
    let recipients = [
        Contact {
            name: "Jasmeet (Jazz) Bhatia".into(),
            email: "jazz@example.org".into(),
            saved: true,
            favorite: false,
        },
        Contact {
            name: "Jasmeet (Japan) Bhatia".into(),
            email: "japan@example.org".into(),
            saved: true,
            favorite: false,
        },
        Contact {
            name: "James Schneider".into(),
            email: "james@example.org".into(),
            saved: true,
            favorite: false,
        },
        Contact {
            name: "Björk (B)".into(),
            email: "bjork@example.org".into(),
            saved: true,
            favorite: false,
        },
    ]
    .iter()
    .map(Contact::display)
    .collect::<Vec<_>>()
    .join(", ");
    assert!(recipients.contains("\"Jasmeet (Jazz) Bhatia\""));
    assert!(crate::outgoing::validate_recipients(&recipients, "", "").is_ok());
}

#[test]
fn contact_vim_field_operations_preserve_unicode_and_undo() {
    let mut editor = ContactEdit::new(None);
    editor.insert_text("Jasmeet (Jazz)");
    editor.mode = crate::app::ComposeMode::Normal;
    editor.cursor = 0;
    editor.move_word(true);
    assert!(editor.cursor > 0);
    editor.clear_line();
    assert!(editor.name.is_empty());
    editor.undo();
    assert_eq!(editor.name, "Jasmeet (Jazz)");
    editor.toggle();
    editor.insert_text("jazz@example.org");
    assert_eq!(editor.email, "jazz@example.org");
    editor.clear_line();
    assert!(editor.email.is_empty());
    editor.undo();
    assert_eq!(editor.email, "jazz@example.org");
}

#[test]
fn own_configured_address_autocompletes_without_overwriting_saved_contact() {
    let config: crate::config::Config = toml::from_str(
        "[[accounts]]\nname = \"Main\"\nsource = \"imap\"\nemail = \"me@example.org\"\nfrom = \"Jazz <me@example.org>\"\n",
    )
    .unwrap();
    let mut book = super::ContactBook::default();
    book.include_account_identities(&config.accounts);
    assert_eq!(
        book.suggest("j", &std::collections::HashSet::new()),
        vec![0]
    );
    assert_eq!(book.entries[0].display(), "Jazz <me@example.org>");
    book.edit(Some("me@example.org"), "Preferred Name", "me@example.org")
        .unwrap();
    book.include_account_identities(&config.accounts);
    assert_eq!(book.entries.len(), 1);
    assert_eq!(book.entries[0].name, "Preferred Name");
}

#[test]
fn recipient_parser_preserves_quoted_commas_and_unicode() {
    let list = "\"Doe, Jane\" <jane@example.org>, Þór <thor@example.org>";
    assert_eq!(recipients(list).len(), 2);
    assert_eq!(recipients(list)[0].0, "Doe, Jane");
    assert_eq!(recipients(list)[1].0, "Þór");
}
#[test]
fn replace_only_active_recipient() {
    let contact = Contact {
        name: "Jane Doe".into(),
        email: "jane@example.org".into(),
        saved: true,
        favorite: false,
    };
    let mut s = "alice@example.org, ja, other@example.org".to_owned();
    let cursor = "alice@example.org, ja".chars().count();
    let point = replace_recipient(&mut s, cursor, &contact);
    assert_eq!(
        s,
        "alice@example.org, Jane Doe <jane@example.org>, other@example.org"
    );
    assert_eq!(
        point,
        "alice@example.org, Jane Doe <jane@example.org>"
            .chars()
            .count()
    );
}
#[test]
fn completing_recipient_normalizes_missing_separator_space() {
    let contact = Contact {
        name: "Jane Doe".into(),
        email: "jane@example.org".into(),
        saved: true,
        favorite: false,
    };
    let mut text = "alice@example.org,ja, other@example.org".to_owned();
    let cursor = "alice@example.org,ja".chars().count();
    let point = replace_recipient(&mut text, cursor, &contact);
    assert_eq!(
        text,
        "alice@example.org, Jane Doe <jane@example.org>, other@example.org"
    );
    assert_eq!(
        point,
        "alice@example.org, Jane Doe <jane@example.org>"
            .chars()
            .count()
    );
}
#[test]
fn completing_recipient_preserves_quoted_comma_in_prior_name() {
    let contact = Contact {
        name: "Zoë, Jane".into(),
        email: "jane@example.org".into(),
        saved: true,
        favorite: false,
    };
    let mut text = "\"Doe, John\" <john@example.org>,  ja, other@example.org".to_owned();
    let cursor = "\"Doe, John\" <john@example.org>,  ja".chars().count();
    let point = replace_recipient(&mut text, cursor, &contact);
    assert_eq!(
        text,
        "\"Doe, John\" <john@example.org>, \"Zoë, Jane\" <jane@example.org>, other@example.org"
    );
    assert_eq!(
        point,
        "\"Doe, John\" <john@example.org>, \"Zoë, Jane\" <jane@example.org>"
            .chars()
            .count()
    );
}

#[test]
fn marked_contacts_survive_favorite_sort_and_search() {
    let mut book = ContactBook::default();
    book.upsert("Alba", "alba@example.org", true).unwrap();
    book.upsert("Bea", "bea@example.org", true).unwrap();
    book.upsert("Cara", "cara@example.org", true).unwrap();
    let mut modal = ContactsModal {
        matches: book.filtered(""),
        view_height: 3,
        ..Default::default()
    };
    modal.toggle_mark(&book);
    assert_eq!(modal.selected, 1);
    assert!(modal.marked.contains("alba@example.org"));
    book.entries[0].favorite = true;
    modal.matches = book.filtered("");
    modal.query = "bea".into();
    modal.matches = book.filtered(&modal.query);
    let ids = modal.action_ids(&book);
    assert!(ids.contains(&0));
}

#[test]
fn visual_contact_range_uses_counted_and_smooth_motions() {
    let mut book = ContactBook::default();
    for id in 0..40 {
        book.upsert(
            &format!("Name{id:02}"),
            &format!("name{id:02}@example.org"),
            true,
        )
        .unwrap();
    }
    let mut modal = ContactsModal {
        matches: book.filtered(""),
        view_height: 8,
        ..Default::default()
    };
    modal.visual_anchor = Some(2);
    modal.selected = 2;
    modal.navigate(40, 5);
    assert_eq!(modal.visual_range(), Some((2, 7)));
    assert_eq!(modal.action_ids(&book).len(), 6);
    modal.smooth(40, 22);
    for _ in 0..22 {
        modal.advance(40);
    }
    assert_eq!(modal.selected, 29);
    assert_eq!(modal.visual_range(), Some((2, 29)));
    modal.mark_visual_range(&book);
    assert_eq!(modal.marked.len(), 28);
    assert_eq!(modal.visual_range(), None);
    assert_eq!(modal.action_ids(&book).len(), 28);
}

#[test]
fn batch_recipient_insert_preserves_quoted_comma_and_other_addresses() {
    let a = Contact {
        name: "Doe, Jane".into(),
        email: "jane@example.org".into(),
        saved: true,
        favorite: false,
    };
    let b = Contact {
        name: "Béa".into(),
        email: "bea@example.org".into(),
        saved: true,
        favorite: true,
    };
    let mut to = "existing@example.org, j, final@example.org".to_owned();
    let cursor = "existing@example.org, j".chars().count();
    let result = replace_recipients(&mut to, cursor, &[&a, &b]);
    assert_eq!(
        to,
        "existing@example.org, \"Doe, Jane\" <jane@example.org>, Béa <bea@example.org>, final@example.org"
    );
    assert_eq!(
        result,
        "existing@example.org, \"Doe, Jane\" <jane@example.org>, Béa <bea@example.org>"
            .chars()
            .count()
    );
}
#[test]
fn learned_contacts_do_not_overwrite_saved_names() {
    let mut book = ContactBook::default();
    book.upsert("Original", "hi@example.org", true).unwrap();
    assert!(!book.upsert("Other", "HI@EXAMPLE.org", false).unwrap());
    assert_eq!(book.entries[0].name, "Original");
}
#[test]
fn learned_aliases_do_not_dirty_the_book_and_missing_names_are_filled() {
    let mut book = ContactBook::default();
    assert!(book.upsert("", "hi@example.org", false).unwrap());
    assert!(book.upsert("First", "HI@example.org", false).unwrap());
    for _ in 0..300 {
        assert!(!book.upsert("Other", "hi@example.org", false).unwrap());
        assert!(!book.upsert("First", "hi@example.org", false).unwrap());
    }
    assert_eq!(book.entries[0].name, "First");
    assert!(book.upsert("Manual", "hi@example.org", true).unwrap());
    assert!(!book.upsert("Other", "hi@example.org", false).unwrap());
    assert_eq!(book.entries[0].name, "Manual");
}

#[test]
fn identical_contact_save_preserves_existing_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("contacts.json");
    let mut book = ContactBook::default();
    book.upsert("Jane", "jane@example.org", true).unwrap();
    let compact = serde_json::to_vec(&book).unwrap();
    std::fs::write(&path, &compact).unwrap();
    book.save(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), compact);
    book.upsert("Changed", "jane@example.org", true).unwrap();
    book.save(&path).unwrap();
    assert_eq!(ContactBook::load(&path).unwrap().entries, book.entries);
}

#[test]
fn contact_json_is_buffered_and_preserves_format() {
    #[derive(Default)]
    struct Sink {
        calls: usize,
        bytes: Vec<u8>,
    }
    impl std::io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.calls += 1;
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut book = ContactBook::default();
    for i in 0..200 {
        book.upsert("Example", &format!("person{i}@example.org"), false)
            .unwrap();
    }
    let mut sink = Sink::default();
    super::write_contact_json(&mut sink, &book).unwrap();
    assert_eq!(sink.calls, 1);
    let mut expected = serde_json::to_vec_pretty(&book).unwrap();
    expected.push(b'\n');
    assert_eq!(sink.bytes, expected);
}

#[test]
fn save_and_load_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("contacts.json");
    let mut book = ContactBook::default();
    book.upsert("Jane", "jane@example.org", true).unwrap();
    book.save(&path).unwrap();
    assert_eq!(ContactBook::load(&path).unwrap().entries, book.entries);
}
#[test]
fn malformed_json_is_not_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("contacts.json");
    std::fs::write(&path, "{not json").unwrap();
    assert!(ContactBook::load(&path).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
}
#[test]
fn completing_recipient_preserves_quoted_names() {
    let contact = Contact {
        name: "Doe, Jane".into(),
        email: "jane@example.org".into(),
        saved: true,
        favorite: false,
    };
    assert_eq!(contact.display(), "\"Doe, Jane\" <jane@example.org>");
    let mut text = "ja".to_owned();
    let end = replace_recipient(&mut text, 2, &contact);
    assert_eq!(text, "\"Doe, Jane\" <jane@example.org>, ");
    assert_eq!(end, text.chars().count());
}
#[test]
fn fuzzy_and_favorites() {
    let mut book = ContactBook::default();
    book.upsert("Jane Doe", "jane@example.org", true).unwrap();
    book.upsert("John Smith", "john@example.org", false)
        .unwrap();
    assert_eq!(book.suggest("jdo", &HashSet::new()), vec![0]);
    assert_eq!(book.suggest("ja", &HashSet::new()), vec![0]);
    assert_eq!(book.suggest("j", &HashSet::new()), vec![0]);
    assert!(book.suggest("s", &HashSet::new()).is_empty());
}
#[test]
fn short_autocomplete_does_not_match_characters_in_email_domains() {
    let mut book = ContactBook::default();
    book.upsert("Jane Doe", "jane@example.org", true).unwrap();
    book.upsert("John Smith", "john@example.org", false)
        .unwrap();
    assert_eq!(book.suggest("ja", &HashSet::new()), vec![0]);
    // Longer input still benefits from fuzzy matching (initials in a name).
    assert_eq!(book.suggest("jdo", &HashSet::new()), vec![0]);
    assert_eq!(book.suggest("jo", &HashSet::new()), vec![1]);
}
#[test]
fn short_autocomplete_matches_a_name_word_or_email_local_part() {
    let mut book = ContactBook::default();
    book.upsert("Doe, Jane", "person@example.org", true)
        .unwrap();
    book.upsert("Other", "jane.doe@example.org", false).unwrap();
    assert_eq!(book.suggest("ja", &HashSet::new()), vec![1, 0]);
    let excluded = HashSet::from(["person@example.org".to_owned()]);
    assert_eq!(book.suggest("ja", &excluded), vec![1]);
}
#[test]
fn manually_saved_favorite_is_suggested_even_for_own_email() {
    let mut book = ContactBook::default();
    book.upsert("Personal Account", "me@example.org", true)
        .unwrap();
    book.entries[0].favorite = true;
    // Account identity is not a disqualifier. Sending a test message to
    // yourself is a useful and valid composition workflow.
    assert_eq!(book.suggest("p", &HashSet::new()), vec![0]);
    assert_eq!(book.suggest("personal", &HashSet::new()), vec![0]);
    assert_eq!(book.suggest("me@", &HashSet::new()), vec![0]);
}
#[test]
fn single_letter_suggestions_do_not_expose_learned_only_contacts() {
    let mut book = ContactBook::default();
    book.upsert("Jason Saved", "saved@example.org", true)
        .unwrap();
    book.upsert("Jared Learned", "learned@example.org", false)
        .unwrap();
    assert_eq!(book.suggest("j", &HashSet::new()), vec![0]);
    assert_eq!(book.suggest("ja", &HashSet::new()), vec![0, 1]);
    let excluded = HashSet::from(["saved@example.org".to_owned()]);
    assert!(book.suggest("j", &excluded).is_empty());
}
#[test]
fn smooth_scroll_honors_boundaries() {
    let mut modal = ContactsModal {
        view_height: 10,
        ..Default::default()
    };
    modal.smooth(200, 25);
    for _ in 0..25 {
        modal.advance(200);
    }
    assert_eq!(modal.selected, 25);
    assert_eq!(modal.scroll, 16);
    assert!(modal.smooth_target.is_none());
}
