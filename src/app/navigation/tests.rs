use super::*;

#[test]
fn bounded_navigation_is_safe_for_empty_and_filtered_lists() {
    assert_eq!(bounded_index(0, 0, 1), 0);
    assert_eq!(bounded_index(0, 5, -1), 0);
    assert_eq!(bounded_index(3, 5, 10), 4);
    assert_eq!(wrapped_index(0, 3, -1), 2);
    assert_eq!(wrapped_index(2, 3, 1), 0);
    assert_eq!(wrapped_index(999, 3, 0), 0);
    assert_eq!(wrapped_index(0, 3, isize::MIN), 1);
}

#[test]
fn filtered_navigation_handles_empty_results_and_stale_indices() {
    let indices = [2, 7, 10];
    assert_eq!(filtered_move(&[], 123, 1, false), None);
    assert_eq!(filtered_move(&indices, 7, 1, false), Some((10, 2)));
    assert_eq!(filtered_move(&indices, 10, 1, false), Some((10, 2)));
    assert_eq!(filtered_move(&indices, 10, 1, true), Some((2, 0)));
    assert_eq!(filtered_move(&indices, 999, -1, false), Some((2, 0)));
}

#[test]
fn smooth_scroll_steps_to_destination_and_handles_list_shrinking() {
    let mut target = Some(3);
    assert_eq!(smooth_step(0, &mut target, 5), (1, true));
    assert_eq!(target, Some(3));
    assert_eq!(smooth_step(1, &mut target, 5), (2, true));
    assert_eq!(smooth_step(2, &mut target, 5), (3, true));
    assert_eq!(target, None);
    let mut target = Some(999);
    assert_eq!(smooth_step(3, &mut target, 4), (3, false));
    assert_eq!(target, None);
    assert_eq!(smooth_step(0, &mut target, 0), (0, false));
}

#[test]
fn row_reveal_preserves_scrolloff_on_short_and_wrapped_views() {
    assert_eq!(reveal_row(0, 5, 1, 20, 3), 5);
    assert_eq!(reveal_row(0, 19, 10, 10, 3), 10);
    assert_eq!(reveal_row(8, 4, 10, 20, 3), 1);
    assert_eq!(reveal_row(80, 99, 20, 80, 4), 80);
}
