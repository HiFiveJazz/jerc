use super::*;
use crate::theme::load_themes;

#[test]
fn delete_account_confirmation_reuses_yes_no_buttons_without_cleanup_details() {
    use ratatui::{Terminal, backend::TestBackend};
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| draw_delete_account_confirmation(frame, &theme, "Personal"))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered = (0u16..24)
        .map(|y| {
            (0u16..80)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<Vec<_>>()
                .concat()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Delete Email Account"), "{rendered}");
    assert!(
        rendered.contains("Delete email account \"Personal\" from jerc?"),
        "{rendered}"
    );
    assert!(rendered.contains("[Y]es"), "{rendered}");
    assert!(rendered.contains("[N]o"), "{rendered}");
    assert!(!rendered.contains("Remove local email account"));
    assert!(!rendered.contains("OAuth"));
    assert!(!rendered.contains("cached mail"));
    assert!(!rendered.contains("postponed drafts"));
    assert!(!rendered.contains("[n/Esc]"));
}

#[test]
fn mail_review_uses_action_specific_titles_and_archive_warning_color() {
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let (archive_title, archive_border, archive_yes) = mail_review_presentation(&theme, true);
    let (delete_title, delete_border, delete_yes) = mail_review_presentation(&theme, false);
    assert_eq!(archive_title.trim(), "Archive Emails");
    assert_eq!(delete_title.trim(), "Delete Emails");
    assert_eq!(archive_border.fg, Some(theme.warning));
    assert_eq!(archive_yes.bg, Some(theme.warning));
    assert_eq!(delete_border.fg, Some(theme.error));
    assert_eq!(delete_yes.bg, Some(theme.error));
}

#[test]
fn mail_review_columns_align_and_truncate_both_fields_independently() {
    let theme = load_themes().into_iter().next().unwrap();
    let width = 58;
    let one = mail_review_line(
        Some(1),
        2,
        "Short",
        "alice@example.com",
        width,
        &theme,
        false,
    );
    let long = mail_review_line(
        Some(12),
        2,
        "A very long title with kanji 漢字 and more words that must not eat the sender column",
        "really.really.long.email.address@example-larger-than-normal-domain.test",
        width,
        &theme,
        true,
    );
    let header = mail_review_line(None, 2, "Subject", "From", width, &theme, false);
    let subject_start = UnicodeWidthStr::width(one.spans[0].content.as_ref());
    assert_eq!(
        subject_start,
        UnicodeWidthStr::width(long.spans[0].content.as_ref())
    );
    assert_eq!(
        subject_start,
        UnicodeWidthStr::width(header.spans[0].content.as_ref())
    );
    let address_offset = |line: &Line<'_>| {
        line.spans[..3]
            .iter()
            .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
            .sum::<usize>()
    };
    assert_eq!(address_offset(&one), address_offset(&long));
    assert_eq!(address_offset(&one), address_offset(&header));
    assert_eq!(one.spans[3].content.as_ref(), "alice@example.com");
    assert!(long.spans[1].content.contains('…'));
    assert!(long.spans[3].content.contains('…'));
    assert!(long.spans[1].style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(long.spans[1].style.bg, Some(theme.popup_bg));
    for row in [&one, &long, &header] {
        assert!(
            row.spans
                .iter()
                .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
                .sum::<usize>()
                <= width,
            "review row exceeded {width} terminal columns: {row:?}"
        );
    }
}

#[test]
fn mail_review_highlight_follows_scroll_and_keeps_selected_email_visible() {
    use ratatui::{Terminal, backend::TestBackend};
    let theme = load_themes().into_iter().next().unwrap();
    let rows = (0..50)
        .map(|i| MailReviewItem {
            subject: format!("Subject-{i:02}"),
            from_address: format!("sender-{i:02}@example.com"),
        })
        .collect::<Vec<_>>();
    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    terminal
        .draw(|frame| {
            draw_mail_review_dialog(frame, &theme, "Archive 50 emails?", &rows, 34, true)
        })
        .unwrap();
    let rendered = (0u16..20)
        .map(|y| {
            (0u16..80)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Archive Emails"), "{rendered}");
    assert!(rendered.contains("Subject"), "{rendered}");
    assert!(rendered.contains("From"), "{rendered}");
    assert!(rendered.contains("Subject-34"), "{rendered}");
    assert!(rendered.contains("sender-34@example.com"), "{rendered}");
    assert!(!rendered.contains("Subject-00"), "{rendered}");
    assert!(rendered.contains("[Y]es"), "{rendered}");
    assert!(rendered.contains("[N]o"), "{rendered}");
    assert!(!rendered.contains("IMAP expunge"));
}

#[test]
fn mail_review_fits_small_terminal_without_adding_a_second_row() {
    use ratatui::{Terminal, backend::TestBackend};
    let theme = load_themes().into_iter().next().unwrap();
    let rows = vec![MailReviewItem {
        subject: "A very very very long email subject".to_owned(),
        from_address: "someone.with.a.long.address@example.com".to_owned(),
    }];
    for (width, height) in [(40u16, 15u16), (60u16, 16u16)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                draw_mail_review_dialog(
                    frame,
                    &theme,
                    "Move 1 email to Trash?",
                    &rows,
                    0,
                    false,
                );
            })
            .unwrap();
        let rendered = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Delete Emails"), "{rendered}");
        assert!(rendered.contains("[Y]es"), "{rendered}");
    }
}
