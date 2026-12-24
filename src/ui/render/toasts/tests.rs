use super::*;
use ratatui::{Terminal, backend::TestBackend};
use std::time::Instant;

fn app() -> App {
    // No actual mail workers or setup overlay is needed to draw a toast.
    let config: crate::config::Config =
        toml::from_str("[[accounts]]\nname = \"Test\"\nsource = \"maildir:///tmp/mail\"").unwrap();
    App::new(&config, vec![])
}

fn screen_row(terminal: &Terminal<TestBackend>, width: u16, row: u16) -> String {
    let buffer = terminal.backend().buffer();
    (0..width).map(|x| buffer[(x, row)].symbol()).collect()
}

#[test]
fn error_wraps_in_top_right_instead_of_reappearing_in_the_footer() {
    let mut app = app();
    app.status = crate::app::StatusLine::error(
        "Cannot save draft: remote server rejected the requested folder",
    );
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let rows: Vec<_> = (0..24).map(|y| screen_row(&terminal, 100, y)).collect();
    assert!(rows[1].contains("Error"));
    let top = rows[..12].join("\n");
    assert!(top.contains("Cannot save draft"));
    assert!(top.contains("requested folder"));
    assert!(!rows[23].contains("Cannot save draft"));
    assert!(rows[1].find("Error").unwrap() >= 50);
}

#[test]
fn very_long_errors_are_clipped_with_a_history_hint_not_over_the_footer() {
    let mut app = app();
    app.status = crate::app::StatusLine::error("server error ".repeat(100));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let top: String = (0..12).map(|y| screen_row(&terminal, 80, y)).collect();
    assert!(top.contains("Tab for details"), "{top}");
    assert!(!screen_row(&terminal, 80, 23).contains("server error"));
}

#[test]
fn resize_and_tiny_viewports_do_not_panic_or_leave_a_hidden_toast_in_the_footer() {
    let mut app = app();
    app.status = crate::app::StatusLine::error("long error 界".repeat(80));
    app.refresh_toasts(Instant::now());
    for (width, height) in [(18, 5), (25, 6), (40, 10), (120, 40)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                draw_toasts(frame, &mut app);
                super::super::draw_status(frame, &app, Rect::new(0, height - 1, width, 1));
            })
            .unwrap();
        assert!(!screen_row(&terminal, width, height - 1).contains("long error"));
    }
}

#[test]
fn toast_uses_terminal_default_background_even_over_a_colored_widget() {
    let mut app = app();
    app.status = crate::app::StatusLine::notify("Email sent");
    app.refresh_toasts(Instant::now());
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal
        .draw(|frame| {
            frame.render_widget(
                Block::default().style(Style::default().bg(Color::DarkGray)),
                frame.area(),
            );
            draw_toasts(frame, &mut app);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let width = toast_width(Rect::new(0, 0, 100, 24));
    let x = 100 - width - 1;
    // Border, letter, and padding all use the terminal's background.
    for row in 1..4 {
        for col in x..x + width {
            assert_eq!(
                buffer[(col, row)].bg,
                Color::Reset,
                "toast cell {col},{row}"
            );
        }
    }
    assert_eq!(buffer[(x - 1, 2)].bg, Color::DarkGray);
}
