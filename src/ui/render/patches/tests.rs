use super::*;
use ratatui::{Terminal, backend::TestBackend};

#[test]
fn patch_actions_are_visible_on_small_terminals() {
    let theme = crate::theme::load_themes().into_iter().next().unwrap();
    for (width, height) in [(40, 8), (24, 4), (40, 3)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw_patch_action_picker(frame, &theme, 1))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|pos| buffer[pos].symbol())
            .collect::<String>();
        assert!(
            text.contains("Apply numbered"),
            "missing selected option at {width}x{height}"
        );
        assert!(!text.contains("Choose what"));
    }
}

#[test]
fn long_patch_series_keeps_selected_row_visible() {
    let theme = crate::theme::load_themes().into_iter().next().unwrap();
    let patches = (1..=35)
        .map(|i| {
            (
                crate::model::MessageId(i.to_string()),
                format!("patch-{i:02}"),
            )
        })
        .collect::<Vec<_>>();
    let mut terminal = Terminal::new(TestBackend::new(40, 5)).unwrap();
    terminal
        .draw(|frame| draw_patch_rows(frame, &theme, Rect::new(0, 0, 40, 5), &patches, 34))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let text = (0..5)
        .flat_map(|y| (0..40).map(move |x| (x, y)))
        .map(|pos| buffer[pos].symbol())
        .collect::<String>();
    assert!(text.contains("35 patch-35"));
    assert!(text.contains("1 patch-34"));
    assert!(!text.contains("patch-01"));
}

#[test]
fn patch_popup_is_content_sized() {
    assert_eq!(patch_popup(Rect::new(0, 0, 160, 50), 36, 2).height, 4);
    assert_eq!(
        patch_popup(Rect::new(0, 0, 20, 3), 36, 2),
        Rect::new(0, 0, 20, 3)
    );
}
