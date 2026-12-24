use super::*;
use crate::app::NoticeRow;
use crate::theme::load_themes;

fn review_row() -> NoticeRow {
    NoticeRow {
        id: "test".into(),
        level: "Action",
        account: "Burner".into(),
        kind: "Review",
        summary: "Move to [Gmail]/Trash · INBOX · result uncertain".into(),
        details: "Burner  |  Manual review\n\nOperation: Move to [Gmail]/Trash\nSource: INBOX\nUIDVALIDITY: 1\nMessage IDs: imap-uid:1:4225".into(),
        review: None,
        first_seen: 0,
    }
}

#[test]
fn notice_table_header_matches_visible_row_offsets() {
    use ratatui::{Terminal, backend::TestBackend};
    let theme = load_themes().into_iter().next().unwrap();
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = App::new(&config, vec![]);
    let rows = vec![review_row()];
    let mut terminal = Terminal::new(TestBackend::new(120, 16)).unwrap();
    terminal
        .draw(|frame| {
            draw_notice_list(frame, &mut app, &theme, Rect::new(0, 0, 120, 16), &rows)
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let row_text = |y| {
        (0u16..120)
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
    };
    let header = row_text(0);
    let first = row_text(1);
    assert_eq!(header.find('#'), first.find('1'));
    assert_eq!(header.find("Account"), first.find("Burner"));
    assert_eq!(header.find("Level"), first.find("Action"));
    assert_eq!(header.find("Type"), first.find("Review"));
    assert_eq!(header.find("Summary"), first.find("Move to"));
}

#[test]
fn notice_reader_uses_mail_header_and_bold_field_labels() {
    let theme = load_themes().into_iter().next().unwrap();
    let lines = notice_reader_lines(&review_row(), &theme, 80);
    let contents = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    assert!(contents.iter().any(|line| line == "Level: Action"));
    assert!(contents.iter().any(|line| line == "Account: Burner"));
    assert!(
        !contents
            .iter()
            .any(|line| line.contains("Burner  |  Manual review"))
    );
    for label in ["Operation: ", "Source: ", "UIDVALIDITY: ", "Message IDs: "] {
        let line = lines
            .iter()
            .find(|line| line.spans.first().is_some_and(|span| span.content == label))
            .unwrap();
        assert!(
            line.spans[0].style.add_modifier.contains(Modifier::BOLD),
            "{label} should be bold"
        );
        assert_eq!(line.spans[0].style.fg, Some(theme.warning));
    }
}

#[test]
fn unstructured_errors_and_urls_are_not_rewritten_as_labels() {
    let theme = load_themes().into_iter().next().unwrap();
    let line = notice_detail_line("https://example.org:9443 failed", &theme);
    assert_eq!(line.spans.len(), 1);
    assert_eq!(line.spans[0].content, "https://example.org:9443 failed");
}

#[test]
fn notices_header_and_rows_share_exact_table_columns() {
    let (columns, _account_width, _level_width, with_type) = notice_columns(120, 24);
    assert!(with_type);
    assert_eq!(columns.len(), 6); // #, check, account, level, type, summary
    let (narrow, _, _, with_type) = notice_columns(60, 24);
    assert!(!with_type);
    assert_eq!(narrow.len(), 5);
}

#[test]
fn notice_counter_uses_singular_plural_at_bottom_right() {
    use ratatui::{Terminal, backend::TestBackend};
    let theme = load_themes().into_iter().next().unwrap();
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = App::new(&config, vec![]);
    for (count, label) in [(1usize, "1 notice"), (2, "2 notices")] {
        let rows = vec![review_row(); count];
        let mut terminal = Terminal::new(TestBackend::new(80, 15)).unwrap();
        terminal
            .draw(|frame| {
                draw_notice_list(frame, &mut app, &theme, Rect::new(0, 0, 80, 15), &rows)
            })
            .unwrap();
        let bottom = terminal.backend().buffer();
        let line = (0..80)
            .map(|x| bottom[(x, 14)].symbol())
            .collect::<String>();
        assert!(line.trim_end().ends_with(label), "{line:?}");
    }
}

#[test]
fn notice_dismissal_reuses_mail_confirmation_buttons() {
    use ratatui::{Terminal, backend::TestBackend};
    let theme = load_themes().into_iter().next().unwrap();
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = App::new(&config, vec![]);
    app.notices.confirming = vec!["notice-1".to_owned()];
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| draw_notice_confirmation(frame, &app, &theme))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let all = (0..24)
        .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("[Y]es"), "{all}");
    assert!(all.contains("[N]o"), "{all}");
    assert!(all.contains("Dismiss this notice?"), "{all}");
}

#[test]
fn monochrome_notice_icon_is_shared_with_mail_header() {
    assert_eq!(crate::ui::NOTICE_HAZARD_ICON, "!");
    assert_eq!(
        unicode_width::UnicodeWidthStr::width(crate::ui::NOTICE_HAZARD_ICON),
        1
    );
}
