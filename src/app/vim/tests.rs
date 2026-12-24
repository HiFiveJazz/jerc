use super::*;

#[test]
fn reader_navigation_preserves_preferred_column_through_short_and_empty_rows() {
    let text = "abcdef\nx\n\nuvwxyz";
    let mut nav = ReaderNavigation {
        column: 4,
        ..ReaderNavigation::default()
    };
    assert!(nav.execute(ReadMotion::Vertical(1), text, 4));
    assert_eq!((nav.row, nav.column), (1, 0));
    assert_eq!(nav.preferred_column, Some(4));
    assert!(!nav.execute(ReadMotion::Smooth(20), text, 4));
    assert!(nav.advance(text, 4));
    assert_eq!((nav.row, nav.column), (2, 0));
    assert!(nav.advance(text, 4));
    assert_eq!((nav.row, nav.column), (3, 4));
    assert!(!nav.active());
    nav.execute(ReadMotion::Horizontal(-2), text, 4);
    assert_eq!(nav.preferred_column, None);
    nav.execute(ReadMotion::Vertical(-3), text, 4);
    assert_eq!((nav.row, nav.column), (0, 2));
}

#[test]
fn reader_navigation_bounds_smooth_scroll_and_visual_range_after_resize() {
    let mut nav = ReaderNavigation::default();
    nav.toggle_visual(false, 4);
    nav.execute(ReadMotion::Smooth(100), "abc\nx\ny\nz", 4);
    nav.clamp_document("abc\nx", 2);
    assert!(nav.advance("abc\nx", 2));
    assert_eq!(nav.row, 1);
    assert!(!nav.active());
    assert_eq!(
        reader_selection_text("abc\nx", nav.visual_range().unwrap()),
        "abc\nx"
    );
    nav.toggle_visual(true, 2);
    assert!(nav.visual_linewise);
    nav.toggle_visual(false, 2);
    assert!(!nav.visual_linewise);
    assert!(nav.visual_range().is_some());
    nav.toggle_visual(false, 2);
    assert!(nav.visual_range().is_none());
    nav.execute(ReadMotion::Jump(usize::MAX), "", 0);
    nav.clamp_document("", 0);
    assert_eq!((nav.row, nav.column), (0, 0));
    assert!(!nav.active());
}

#[test]
fn reader_navigation_word_paragraph_and_column_motions_use_one_executor() {
    let text = "  café words\n\nlast line";
    let mut nav = ReaderNavigation::default();
    nav.execute(ReadMotion::FirstNonBlank, text, 3);
    assert_eq!(nav.column, 2);
    nav.execute(
        ReadMotion::Word {
            backward: false,
            count: 1,
        },
        text,
        3,
    );
    assert_eq!((nav.row, nav.column), (0, 7));
    nav.execute(
        ReadMotion::Paragraph {
            forward: true,
            count: 1,
        },
        text,
        3,
    );
    assert_eq!((nav.row, nav.column), (2, 0));
    nav.execute(ReadMotion::LastColumn, text, 3);
    assert_eq!(nav.column, 8);
    nav.execute(ReadMotion::Jump(0), text, 3);
    nav.execute(ReadMotion::FirstColumn, text, 3);
    assert_eq!((nav.row, nav.column), (0, 0));
}

#[test]
fn read_motion_shares_counted_jumps_and_scroll_keys() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut count = None;
    let mut pending_g = false;
    let mut decode = |code, modifiers| {
        read_motion(
            KeyEvent::new(code, modifiers),
            &mut count,
            &mut pending_g,
            100,
            20,
            22,
            99_999,
        )
    };
    let plain = KeyModifiers::NONE;
    assert_eq!(
        decode(KeyCode::Char('0'), plain),
        Some(ReadMotion::FirstColumn)
    );
    assert_eq!(decode(KeyCode::Char('2'), plain), Some(ReadMotion::Pending));
    assert_eq!(decode(KeyCode::Char('0'), plain), Some(ReadMotion::Pending));
    assert_eq!(
        decode(KeyCode::Char('G'), plain),
        Some(ReadMotion::Jump(19))
    );
    assert_eq!(decode(KeyCode::Char('g'), plain), Some(ReadMotion::Pending));
    assert_eq!(decode(KeyCode::Char('g'), plain), Some(ReadMotion::Jump(0)));
    assert_eq!(
        decode(KeyCode::Char('G'), plain),
        Some(ReadMotion::Jump(99))
    );
    assert_eq!(
        decode(KeyCode::Char('k'), KeyModifiers::CONTROL),
        Some(ReadMotion::Smooth(-22))
    );
    assert_eq!(
        decode(KeyCode::Char('d'), KeyModifiers::CONTROL),
        Some(ReadMotion::Vertical(10))
    );
}

#[test]
fn unicode_motions_and_visual_ranges_use_character_offsets() {
    assert_eq!(byte_offset("a😊é", 2), 5);
    assert_eq!(text_range("a😊é", 1, 3), Some("😊é"));
    assert_eq!(text_range("a😊é", 1, 99), Some("😊é"));
    assert_eq!(text_range("a😊é", 3, 4), None);
    assert_eq!(text_range("a😊é", 1, 1), None);
    assert_eq!(horizontal(0, 3, -1), 0);
    assert_eq!(horizontal(1, 3, 100), 3);
    assert_eq!(visual_chars(3, 1, 4), Some((1, 4)));
    assert_eq!(visual_chars(0, 0, 0), None);
    assert_eq!(word_start("first second", 0, false, true), 6);
    assert_eq!(word_start("first second", 8, true, true), 6);
    assert_eq!(word_end("first second", 0, false), 4);
    assert_eq!(word_end("first second", 4, false), 11); // advances to next word
    assert_eq!(word_end("first second", 5, false), 11);
    assert_eq!(word_end("éé 😊abc", 0, false), 1);
    assert_eq!(word_end("", 0, true), 0);
}

#[test]
fn nested_text_objects_work_in_reader_and_composer() {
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
    assert_eq!(inner_text_object_range("{empty}", 0, '('), None);
    assert!(is_word_char('é'));
    assert!(!is_word_char('-'));
}

#[test]
fn marked_and_visual_ranges_combine_without_duplicates_or_losing_hidden_marks() {
    let visible = [1, 3, 5];
    let all = [1, 2, 3, 4, 5];
    let marks = HashSet::from([2, 3]);
    assert_eq!(selected(&visible, &all, 2, Some(1), &marks), vec![3, 5, 2]);
    assert_eq!(selected(&visible, &all, 0, None, &HashSet::new()), vec![1]);
    assert_eq!(
        selected(&visible, &all, 9, None, &HashSet::new()),
        Vec::<i32>::new()
    );
}

#[test]
fn marking_a_whole_range_twice_toggles_it_as_a_group() {
    let mut marks = HashSet::from([2]);
    toggle_group(&mut marks, &[2, 3]);
    assert_eq!(marks, HashSet::from([2, 3]));
    toggle_group(&mut marks, &[2, 3]);
    assert!(marks.is_empty());
}
