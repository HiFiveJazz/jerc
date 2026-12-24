use super::*;

#[test]
fn pending_sequences_do_not_overlap_and_zero_without_count_is_a_motion() {
    let mut sequence = VimSequence::default();
    assert!(!sequence.push_digit('0', 99));
    assert!(sequence.push_digit('2', 99));
    assert!(sequence.push_digit('0', 99));
    assert_eq!(sequence.take_count(), 20);
    assert!(sequence.push_digit('9', 99));
    assert!(sequence.push_digit('9', 99));
    assert_eq!(sequence.take_count(), 99);
    sequence.start(VimPrefix::Delete);
    assert!(sequence.has_operator());
    sequence.start(VimPrefix::Yank);
    assert_eq!(sequence.take_command(), Some(VimPrefix::Yank));
    assert_eq!(sequence.take_command(), None);
    assert!(!sequence.has_operator());
    sequence.start(VimPrefix::FindForward);
    sequence.clear();
    assert_eq!(sequence.take_command(), None);
    assert_eq!(sequence.take_count(), 1);
}

#[test]
fn bounded_history_supports_undo_redo_and_new_edits_invalidate_redo() {
    let mut history = VimHistory::new(2);
    history.record("initial");
    history.record("second");
    history.record("third");
    assert_eq!(history.undo("current"), Some("third"));
    assert_eq!(history.undo("third"), Some("second"));
    assert_eq!(history.undo("second"), None); // oldest entry evicted
    assert_eq!(history.redo("second"), Some("third"));
    history.record("fourth");
    assert_eq!(history.redo("next"), None);
    assert_eq!(history.undo("next"), Some("fourth"));
}
