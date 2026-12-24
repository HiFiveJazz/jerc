use super::*;
const ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Action",
        key: "a",
        description: "archive",
    },
    HelpEntry {
        category: "Action",
        key: "d",
        description: "delete",
    },
    HelpEntry {
        category: "Action",
        key: "r",
        description: "reply",
    },
];
fn press(code: KeyCode, query: &mut String, selected: &mut usize, scroll: &mut usize) -> bool {
    handle_help_key(
        KeyEvent::new(code, KeyModifiers::NONE),
        ENTRIES,
        query,
        selected,
        scroll,
        HelpKeys::MODAL,
    )
}

#[test]
fn navigation_is_bounded_and_search_resets_selection() {
    let (mut query, mut selected, mut scroll) = (String::new(), 0, 0);
    assert!(!press(
        KeyCode::Down,
        &mut query,
        &mut selected,
        &mut scroll
    ));
    assert_eq!(selected, 1);
    assert!(!press(KeyCode::End, &mut query, &mut selected, &mut scroll));
    assert_eq!(selected, 2);
    assert!(!press(
        KeyCode::Down,
        &mut query,
        &mut selected,
        &mut scroll
    ));
    assert_eq!(selected, 2);
    assert!(!press(
        KeyCode::Char('d'),
        &mut query,
        &mut selected,
        &mut scroll
    ));
    assert_eq!(query, "d");
    assert_eq!(selected, 1);
    assert!(!press(
        KeyCode::Backspace,
        &mut query,
        &mut selected,
        &mut scroll
    ));
    assert_eq!(selected, 0);
    assert!(press(KeyCode::Esc, &mut query, &mut selected, &mut scroll));
}

#[test]
fn question_can_still_be_typed_in_text_mode() {
    let (mut query, mut selected, mut scroll) = (String::from("a"), 0, 0);
    assert!(!handle_help_key(
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
        ENTRIES,
        &mut query,
        &mut selected,
        &mut scroll,
        HelpKeys::TEXT_MODAL
    ));
    assert_eq!(query, "a?");
}
