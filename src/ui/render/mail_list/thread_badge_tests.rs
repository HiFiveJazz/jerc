use super::{mail_columns, thread_subject_prefix};
use ratatui::layout::{Layout, Rect};

#[test]
fn wide_mail_panes_give_extra_width_to_subjects() {
    let columns = |width| {
        Layout::horizontal(mail_columns(42, width))
            .spacing(1)
            .split(Rect::new(5, 0, width, 1))
    };
    let narrow = columns(80);
    let normal = columns(140);
    let wide = columns(220);

    assert!(narrow[2].width < 28);
    assert_eq!(normal[2].width, 28);
    assert_eq!(wide[2].width, 28);
    assert_eq!(wide[3].x, normal[3].x);
    assert_eq!(wide[3].width, normal[3].width + 80);
    assert_eq!(wide[3].x, wide[2].right() + 1);
    assert_eq!(wide[4].width, normal[4].width);
}

#[test]
fn arrows_and_known_counts_fit_the_subject_column() {
    use crate::threading::ThreadRow::*;
    assert_eq!(thread_subject_prefix(Plain, 20), "");
    assert_eq!(thread_subject_prefix(Collapsed(3), 20), "▸ 3 ");
    assert_eq!(thread_subject_prefix(Expanded(3), 20), "▾ 3 ");
    assert_eq!(thread_subject_prefix(Child { last: false }, 20), "  ├─ ");
    assert_eq!(thread_subject_prefix(Child { last: true }, 20), "  └─ ");
    assert_eq!(thread_subject_prefix(Collapsed(10), 3), "▸ ");
    assert_eq!(thread_subject_prefix(Collapsed(10), 2), "");
}
