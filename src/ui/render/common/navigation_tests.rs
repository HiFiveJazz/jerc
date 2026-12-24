use super::{centered_list_window, visible_filtered};

#[test]
fn centered_window_tracks_selection_without_overflow() {
    assert_eq!(centered_list_window(0, 0, 20), 0..0);
    assert_eq!(centered_list_window(100, 200, 0), 0..0);
    assert_eq!(centered_list_window(0, 3, 10), 0..3);
    assert_eq!(centered_list_window(50, 100, 10), 45..55);
    assert_eq!(centered_list_window(99, 100, 10), 90..100);
}

#[test]
fn visible_filtered_is_borrowed_and_keeps_selection_visible() {
    let indices = [1, 4, 9, 15, 20, 30];
    assert_eq!(visible_filtered(&indices, 20, 0, 3), &[9, 15, 20]);
    assert_eq!(visible_filtered(&indices, 4, 4, 3), &[4, 9, 15]);
    assert_eq!(visible_filtered(&indices, 999, 0, 3), &[1, 4, 9]);
    assert!(visible_filtered(&indices, 1, 0, 0).is_empty());
}
