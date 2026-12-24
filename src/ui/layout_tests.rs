use super::*;
#[test]
fn sidebar_is_narrower_by_default_and_bounded() {
    assert_eq!(mailbox_column_width(120, 0), 0);
    assert_eq!(mailbox_column_width(24, 0), 0);
    assert_eq!(mailbox_column_width(120, 22), 26);
    assert_eq!(mailbox_column_width(120, 1), 14);
    assert_eq!(mailbox_column_width(120, 90), 60);
    assert!(mailbox_column_width(40, 50) <= 8);
}
#[test]
fn preview_width_has_bounded_space_for_both_panels() {
    assert_eq!(preview_column_width(100, 57), 57);
    assert_eq!(preview_column_width(100, 1), 25);
    assert_eq!(preview_column_width(100, 99), 75);
    assert_eq!(preview_column_width(24, 57), 12);
}
#[test]
fn destination_panels_are_contiguous_and_inside_popup() {
    let (popup, parent, files, preview, footer) =
        attachment_destination_regions(ratatui::layout::Rect::new(0, 0, 140, 44));
    assert_eq!(parent.right(), files.x);
    assert_eq!(files.right(), preview.x);
    assert_eq!(parent.bottom(), footer.y);
    assert!(footer.bottom() <= popup.bottom());
}

#[test]
fn attachment_panels_are_inside_popup() {
    let (_, list, preview, footer) =
        attachment_regions(ratatui::layout::Rect::new(0, 0, 120, 40));
    assert_eq!(list.x + list.width, preview.x);
    assert_eq!(preview.y + preview.height, footer.y);
    assert_eq!(footer.height, 0);
}
