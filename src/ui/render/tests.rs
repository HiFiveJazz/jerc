//! Tests for the parent module; kept alongside the implementation.
use super::{
    ReaderView, mailbox_row_text, pad_reader_line, reader_word_at, relative_number,
    rich_html_style, subject_for_list, truncate_display_width, word_match_ranges,
};
use crate::app::ComposeMode;
use crate::model::HtmlSpanStyle;
use crate::theme::load_themes;
use ratatui::style::Color;
use unicode_width::UnicodeWidthStr;

#[test]
fn shortcut_footer_fits_complete_actions_and_preserves_escape() {
    let theme = load_themes().into_iter().find(|theme| theme.id == "tokyo-night").unwrap();
    let shortcuts = [("↑↓", "move"), ("Ctrl-e", "rebind"), ("Esc", "close")];
    let footer_text = |width| {
        super::shortcut_footer(&theme, width, &shortcuts)
            .spans.into_iter().map(|span| span.content).collect::<Vec<_>>().join("")
    };
    assert_eq!(footer_text(80), "↑↓ move  Ctrl-e rebind  Esc close");
    assert_eq!(footer_text(24), "Ctrl-e rebind  Esc close");
    assert_eq!(footer_text(12), "Esc close");
    assert_eq!(footer_text(5), "Esc");
    assert_eq!(footer_text(2), "");
}

#[test]
fn visual_ranges_are_muted_and_marks_remain_blue() {
    use crate::config::VisualSelectionStyle;
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    assert_eq!(
        super::browser_row_style(
            &theme,
            VisualSelectionStyle::Gutter,
            true,
            false,
            true,
            false
        ),
        theme.current_line()
    );
    assert_eq!(
        super::browser_row_style(
            &theme,
            VisualSelectionStyle::Gutter,
            true,
            false,
            false,
            false
        ),
        theme.text()
    );
    assert_eq!(
        super::browser_row_style(&theme, VisualSelectionStyle::Row, true, false, false, false).bg,
        Some(theme.visual_selection_bg)
    );
    assert_eq!(
        super::browser_row_style(&theme, VisualSelectionStyle::Row, false, true, true, false),
        theme.current_line()
    );
    assert_eq!(
        super::browser_row_style(&theme, VisualSelectionStyle::Row, true, true, true, false),
        theme.current_line()
    );
    assert_eq!(
        super::browser_row_style(&theme, VisualSelectionStyle::Row, false, true, true, true),
        theme.unread().bg(theme.popup_bg)
    );
    for unread in [false, true] {
        let base = if unread { theme.unread() } else { theme.text() };
        assert_eq!(
            super::browser_row_style(
                &theme,
                VisualSelectionStyle::Row,
                true,
                false,
                false,
                unread
            ),
            theme.visual_selection(base)
        );
    }
    assert_eq!(
        super::selection_check_style(&theme, VisualSelectionStyle::Row, true, false, false).fg,
        Some(theme.visual)
    );
    let visual = super::browser_gutter(&theme, true, false);
    assert_eq!(visual.content.as_ref(), "▍");
    assert_eq!(visual.style.fg, Some(theme.visual));
    let marked = super::browser_gutter(&theme, false, true);
    assert_eq!(marked.style.fg, Some(theme.accent));
    let normal = super::browser_gutter(&theme, false, false);
    assert_eq!(normal.content.as_ref(), "▏");
    assert_eq!(normal.style.fg, Some(theme.border));
    assert_eq!(
        super::selection_check_style(&theme, VisualSelectionStyle::Gutter, true, false, false).fg,
        Some(theme.visual)
    );
    assert_eq!(
        super::selection_check_style(&theme, VisualSelectionStyle::Row, true, false, true).fg,
        Some(theme.visual)
    );
    assert_eq!(
        super::selection_check_style(&theme, VisualSelectionStyle::Row, false, true, true).fg,
        Some(theme.accent)
    );
}

#[test]
fn contact_check_reuses_favorite_or_saved_icon_cell() {
    assert_eq!(super::contact_list_icon(false, false, false, false), "  ");
    assert_eq!(super::contact_list_icon(true, false, false, false), "★ ");
    assert_eq!(super::contact_list_icon(false, true, false, false), "● ");
    assert_eq!(super::contact_list_icon(true, true, true, false), "✓ ");
    assert_eq!(super::contact_list_icon(true, true, false, true), "✓ ");
}

#[test]
fn contacts_have_markers_only_on_selected_rows() {
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    assert_eq!(
        super::contact_gutter(&theme, false, false).content.as_ref(),
        " "
    );
    let visual = super::contact_gutter(&theme, true, false);
    assert_eq!(visual.content.as_ref(), "▍");
    assert_eq!(visual.style.fg, Some(theme.visual));
    let marked = super::contact_gutter(&theme, false, true);
    assert_eq!(marked.content.as_ref(), "▍");
    assert_eq!(marked.style.fg, Some(theme.accent));
}

#[test]
fn contact_editing_shows_a_block_cursor_in_normal_and_visual_modes() {
    use crate::contacts::ContactEdit;
    let theme = load_themes().into_iter().next().expect("theme");
    let mut edit = ContactEdit::new(None);
    edit.name = "Jazz".into();
    edit.cursor = 2;
    edit.mode = ComposeMode::Normal;
    let normal = super::contact_editor_field_spans("Name", &edit.name, &edit, false, &theme);
    assert_eq!(normal[3].content.as_ref(), "z");
    assert_eq!(normal[3].style.bg, Some(Color::White));
    assert_eq!(normal[3].style.fg, Some(Color::Black));
    edit.cursor = edit.name.chars().count();
    let end = super::contact_editor_field_spans("Name", &edit.name, &edit, false, &theme);
    assert_eq!(end.last().unwrap().content.as_ref(), " ");
    assert_eq!(end.last().unwrap().style.bg, Some(Color::White));
    edit.mode = ComposeMode::Insert;
    let insert = super::contact_editor_field_spans("Name", &edit.name, &edit, false, &theme);
    assert_ne!(insert.last().unwrap().style.bg, Some(Color::White));
    edit.mode = ComposeMode::Visual;
    edit.visual_anchor = Some(0);
    edit.cursor = 2;
    let visual = super::contact_editor_field_spans("Name", &edit.name, &edit, false, &theme);
    assert_eq!(visual[3].style.bg, Some(Color::White));
    assert_eq!(
        visual[1].style,
        theme.visual_selection(theme.current_line())
    );
    edit.active_email = true;
    edit.email = "a@example.org".into();
    edit.cursor = 0;
    let email = super::contact_editor_field_spans("Email", &edit.email, &edit, true, &theme);
    assert_eq!(email[1].style.bg, Some(Color::White));
}

#[test]
fn editor_highlight_keeps_ordinary_text_unbolded() {
    use ratatui::style::Modifier;
    let theme = load_themes()
        .into_iter()
        .find(|t| t.id == "tokyo-night")
        .unwrap();
    let style = super::editor_current_line_style(&theme);
    assert_eq!(style.bg, Some(theme.popup_bg));
    assert!(!style.add_modifier.contains(Modifier::BOLD));
    assert!(theme.current_line().add_modifier.contains(Modifier::BOLD));
}

#[test]
fn help_descriptions_fit_standard_terminal_and_narrow_layout() {
    let width = super::centered_rect(ratatui::layout::Rect::new(0, 0, 80, 30), 86, 70).width;
    let inner = width - 2; // outer popup borders
    let (category, shortcut, max_description) = super::help_columns(inner);
    assert_eq!((category, shortcut, max_description), (13, 27, 36));
    for entries in [
        crate::app::HELP_ENTRIES,
        crate::app::CONTACT_HELP_ENTRIES,
        crate::app::NOTICE_HELP_ENTRIES,
        crate::app::ATTACHMENT_HELP_ENTRIES,
        crate::app::DESTINATION_HELP_ENTRIES,
        crate::app::PICKER_HELP_ENTRIES,
        crate::app::COMPOSE_HELP_ENTRIES,
        crate::app::SEND_PREVIEW_HELP_ENTRIES,
    ] {
        for entry in entries {
            assert!(
                UnicodeWidthStr::width(entry.description) <= usize::from(max_description),
                "key {} description too wide: {}",
                entry.key,
                entry.description
            );
            assert!(
                UnicodeWidthStr::width(entry.key) <= usize::from(shortcut),
                "key label too wide: {}",
                entry.key
            );
            assert!(
                UnicodeWidthStr::width(entry.category) <= usize::from(category),
                "category too wide: {}",
                entry.category
            );
        }
    }
    for screen_width in 3u16..80 {
        let (category, key, description) = super::help_columns(screen_width.saturating_sub(2));
        assert!(
            category + key + description + 2 <= screen_width,
            "columns overflow width {screen_width}"
        );
    }
}

#[test]
fn preview_resize_highlights_the_existing_divider_only_while_dragging() {
    let theme = load_themes()
        .into_iter()
        .find(|t| t.id == "tokyo-night")
        .unwrap();
    assert_eq!(
        super::preview_split_border_style(&theme, false).fg,
        Some(theme.border)
    );
    assert_eq!(
        super::preview_split_border_style(&theme, true).fg,
        Some(theme.accent)
    );
}

#[test]
fn mail_gutter_only_draws_markers_on_selected_rows() {
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    assert_eq!(
        super::mail_gutter(&theme, false, false).content.as_ref(),
        " "
    );
    let visual = super::mail_gutter(&theme, true, false);
    assert_eq!(visual.content.as_ref(), "▍");
    assert_eq!(visual.style.fg, Some(theme.visual));
    let marked = super::mail_gutter(&theme, false, true);
    assert_eq!(marked.content.as_ref(), "▍");
    assert_eq!(marked.style.fg, Some(theme.accent));
    let both = super::mail_gutter(&theme, true, true);
    assert_eq!(both.content.as_ref(), "▍");
    assert_eq!(both.style.fg, Some(theme.visual));
}

#[test]
fn compose_exit_uses_configured_square_or_rounded_corners() {
    use ratatui::{Terminal, backend::TestBackend, widgets::BorderType};
    for (border_type, expected) in [(BorderType::Plain, '┌'), (BorderType::Rounded, '╭')] {
        let mut theme = load_themes().into_iter().next().unwrap();
        theme.border_type = border_type;
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| super::draw_compose_exit_prompt(frame, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let actual = (0u16..24)
            .flat_map(|y| (0u16..80).map(move |x| (x, y)))
            .find_map(|(x, y)| {
                let symbol = buffer[(x, y)].symbol();
                matches!(symbol, "┌" | "╭").then(|| symbol.chars().next().unwrap())
            });
        assert_eq!(actual, Some(expected), "wrong corner for {border_type:?}");
    }
}

#[test]
fn compose_exit_uses_yes_no_buttons_and_no_escape_hint() {
    use ratatui::{Terminal, backend::TestBackend};
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| super::draw_compose_exit_prompt(frame, &theme))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let lines = (0u16..24)
        .map(|y| {
            (0u16..80)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<Vec<_>>()
                .concat()
        })
        .collect::<Vec<_>>();
    let rendered = lines.join("\n");
    assert!(rendered.contains("[Y]es"));
    assert!(rendered.contains("[N]o"));
    assert!(!rendered.contains("Esc"));
    assert!(!rendered.contains("Keep editing"));
    assert!(!rendered.contains("Discard"));
}

#[test]
fn delete_review_names_align_for_single_and_double_digit_indices() {
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let one = super::review_item_line(1, 2, "First", 40, &theme);
    let ten = super::review_item_line(10, 2, "Tenth", 40, &theme);
    assert_eq!(one.spans.len(), 2); // no colored selection gutter
    assert_eq!(ten.spans.len(), 2);
    assert_eq!(one.spans[0].content.as_ref(), "  1  ");
    assert_eq!(ten.spans[0].content.as_ref(), " 10  ");
    assert_eq!(one.spans[1].content.as_ref(), "First");
    assert_eq!(ten.spans[1].content.as_ref(), "Tenth");
    assert_eq!(
        super::destructive_button_style(&theme).bg,
        Some(theme.error)
    );
}

#[test]
fn contacts_status_uses_account_and_same_mode_slot_as_mail() {
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let mut modal = crate::contacts::ContactsModal::default();
    let normal = super::contact_status_spans(&theme, Some("Gmail"), &modal);
    assert_eq!(normal.len(), 2);
    assert_eq!(normal[0].content.as_ref(), "[Gmail] ");
    assert_eq!(normal[1].content.as_ref(), " NORMAL ");
    assert_eq!(normal[1].style.bg, Some(theme.accent));
    modal.visual_anchor = Some(0);
    let visual = super::contact_status_spans(&theme, Some("Gmail"), &modal);
    assert_eq!(visual[0].content.as_ref(), "[Gmail] ");
    assert_eq!(visual[1].content.as_ref(), " VISUAL ");
    assert_eq!(visual[1].style.bg, Some(theme.visual));
    modal.visual_anchor = None;
    modal.searching = true;
    modal.query = "john".to_owned();
    modal.matches = vec![0, 1];
    let search = super::contact_status_spans(&theme, Some("Gmail"), &modal);
    assert_eq!(search[0].content.as_ref(), "[Gmail] ");
    assert_eq!(search[1].content.as_ref(), " SEARCH ");
    assert_eq!(search[1].style, super::search_mode_style(&theme));
    assert_eq!(search[1].style.bg, visual[1].style.bg);
    assert_eq!(search[2].content.as_ref(), " 2 matches");
    assert!(
        !search.iter().any(|span| span.content.contains("/john")),
        "the editable query belongs above the contacts list"
    );
    let details = super::contact_footer_details(&theme, &modal);
    assert!(
        details.is_empty(),
        "matches belong beside SEARCH, not at mid-footer"
    );
    modal.searching = false;
    assert_eq!(
        super::contact_status_spans(&theme, Some("Gmail"), &modal).len(),
        2
    );
    let filtered = super::contact_footer_details(&theme, &modal);
    assert!(filtered[0].content.contains("filter:/john"));
    modal.marked.insert("test@example.com".to_owned());
    let mut status = super::contact_status_spans(&theme, Some("Gmail"), &modal);
    status.extend(super::contact_footer_details(&theme, &modal));
    assert_eq!(status[0].content.as_ref(), "[Gmail] ");
    assert_eq!(status[1].content.as_ref(), " NORMAL ");
    assert_eq!(
        status[2].content.as_ref(),
        " 1 marked ",
        "marked count should follow the mode immediately at the left"
    );
}

#[test]
fn searching_contacts_opens_same_extra_row_as_message_search() {
    use ratatui::layout::Rect;
    let inner = Rect::new(2, 3, 70, 19);
    let (search, list) = super::contacts_search_layout(inner, true);
    assert_eq!(search, Some(Rect::new(2, 3, 70, 1)));
    assert_eq!(list, Rect::new(2, 4, 70, 18));
    let (search, list) = super::contacts_search_layout(inner, false);
    assert!(search.is_none());
    assert_eq!(list, inner);
    let tiny = Rect::new(0, 0, 10, 1);
    assert_eq!(super::contacts_search_layout(tiny, true), (None, tiny));
}

#[test]
fn mail_and_contacts_use_same_purple_search_badge() {
    for theme in load_themes() {
        let badge = super::search_mode_style(&theme);
        assert_eq!(badge.bg, Some(theme.visual));
        assert_eq!(badge.fg, Some(theme.selected_fg));
    }
}

#[test]
fn contact_count_is_not_part_of_global_status_mode() {
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let modal = crate::contacts::ContactsModal::default();
    let spans = super::contact_status_spans(&theme, Some("Gmail"), &modal);
    assert!(spans.iter().all(|span| !span.content.contains("contacts")));
    assert_eq!(spans[1].content.as_ref(), " NORMAL ");
}

#[test]
fn contact_modals_use_the_terminal_background() {
    let theme = load_themes().into_iter().next().expect("theme");
    let style = super::contact_surface_style(&theme);
    assert_eq!(style.bg, None, "contact UI must not force popup gray");
    assert_eq!(style.fg, theme.text().fg);
}

#[test]
fn active_diff_row_gets_a_distinct_highlight() {
    use super::{PatchLineKind, diff_line_style, plain_reader_line};
    let theme = load_themes().into_iter().next().expect("theme");
    let diff = diff_line_style(PatchLineKind::Remove, &theme);
    let normal = plain_reader_line(
        "- old text",
        0,
        10,
        40,
        ReaderView {
            cursor: 9,
            column: 0,
            visual: None,
            active: true,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        Some(PatchLineKind::Remove),
        None,
    );
    let active = plain_reader_line(
        "- old text",
        0,
        10,
        40,
        ReaderView {
            cursor: 0,
            column: 0,
            visual: None,
            active: true,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        Some(PatchLineKind::Remove),
        None,
    );
    assert_eq!(normal.spans.last().and_then(|s| s.style.bg), diff.bg);
    assert_eq!(
        active.spans.last().and_then(|s| s.style.bg),
        theme.current_line().bg
    );
    assert!(
        !active.spans.last().is_some_and(|s| s
            .style
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD)),
        "only the current relative line number should be bold"
    );

    let added = plain_reader_line(
        "+ new text",
        0,
        10,
        40,
        ReaderView {
            cursor: 0,
            column: 0,
            visual: None,
            active: true,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        Some(PatchLineKind::Add),
        None,
    );
    assert_eq!(
        added.spans.last().and_then(|s| s.style.bg),
        theme.current_line().bg
    );
}

#[test]
fn mailing_list_quotations_are_distinct_from_the_authors_reply() {
    let theme = load_themes().into_iter().next().expect("theme");
    let view = ReaderView {
        cursor: 0,
        column: 0,
        visual: None,
        active: false,
        quoted_diff_highlighting: false,
        theme: &theme,
    };
    let own = super::plain_reader_line("My response", 0, 4, 30, view, None, None);
    let first = super::plain_reader_line("> Original", 1, 4, 30, view, None, None);
    let nested = super::plain_reader_line("> > Earlier", 2, 4, 30, view, None, None);
    let intro = super::plain_reader_line("On Monday, Phillip wrote:", 3, 4, 30, view, None, None);
    assert_eq!(own.spans[0].style.fg, Some(theme.foreground));
    assert_eq!(
        first
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>(),
        "> Original"
    );
    assert!(
        first
            .spans
            .iter()
            .all(|span| span.style.fg == Some(theme.visual))
    );
    assert_eq!(
        nested
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>(),
        "> > Earlier"
    );
    assert!(
        nested
            .spans
            .iter()
            .all(|span| span.style.fg == Some(theme.warning))
    );
    assert_eq!(intro.spans[0].style.fg, Some(theme.visual));
    let patch = super::plain_reader_line(
        "> + added",
        3,
        4,
        30,
        view,
        Some(super::PatchLineKind::Add),
        None,
    );
    assert!(
        patch
            .spans
            .iter()
            .all(|span| span.style.fg == Some(theme.visual))
    );
    assert!(patch.spans.iter().all(|span| span.style.bg.is_none()));
}

#[test]
fn wrapped_body_line_cursor_row_matches_paragraph_layout() {
    use super::reader_visual_cursor_row;
    use ratatui::text::{Line, Span, Text};
    use ratatui::widgets::{Paragraph, Wrap};
    let theme = load_themes().into_iter().next().expect("theme");
    let lines = vec![
        Line::raw("From: Sender"),
        Line::raw("first body line that wraps through several screen rows"),
        Line::from(vec![
            Span::raw("a very long body line with "),
            Span::styled("X", super::reader_cursor_style()),
            Span::raw(" trailing content"),
        ]),
    ];
    let preceding_rows = Paragraph::new(Text::from(lines[..2].to_vec()))
        .wrap(Wrap { trim: false })
        .line_count(20);
    let cursor_row = reader_visual_cursor_row(&lines, 1, 1, 20).unwrap();
    assert!(cursor_row >= preceding_rows);
    assert!(
        cursor_row > 2,
        "wrapped rows must contribute to the scroll position"
    );
    assert_eq!(
        super::reader_active_diff_bg(&theme, theme.error),
        theme.popup_bg
    );
}

#[test]
fn compact_headers_hide_addresses_but_preserve_all_recipient_names() {
    use crate::model::{MessageFlags, MessageId, MessageSummary};
    let theme = load_themes().into_iter().next().expect("theme");
    let message = MessageSummary {
        headers: std::sync::Arc::new(crate::model::MessageHeaders {
            id: MessageId("local-id".into()),
            thread_id: None,
            message_id: Some("message@example.org".into()),
            in_reply_to: None,
            references: vec![].into(),
            from_name: "Alex Sender".into(),
            from_address: "alex@example.org".into(),
            to: "Recipient One <one@example.org>, Recipient Two <two@example.org>".into(),
            cc: "CC Person <cc@example.org>".into(),
            bcc: "BCC Person <bcc@example.org>".into(),
            subject: "Hello".into(),
            timestamp: 0,
            date_label: String::new().into(),
            size: 0,
            has_attachment_hint: false,
            autocrypt_header: None,
            attachment_names_hint: vec![].into(),
        }),
        flags: MessageFlags::empty(),
    };
    let text = |show_details| {
        super::reader_header_lines(&message, show_details, &theme, None)
            .into_iter()
            .map(|line| {
                line.spans
                    .into_iter()
                    .map(|span| span.content.into_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let compact = text(false);
    let expanded = text(true);
    let mut flags = MessageFlags::empty();
    flags.set_flag_color(Some(crate::model::FlagColor::Blue));
    let flag = super::flag_icon_span(
        flags,
        crate::config::FlagIconStyle::Nerd,
        crate::config::FlagPalette::Default,
        &theme,
    );
    let lines = super::reader_header_lines(&message, false, &theme, flag);
    let subject = &lines[3];
    assert_eq!(subject.spans[1].content.as_ref(), "\u{F023B}");
    assert_eq!(subject.spans[1].style.fg, Some(Color::Rgb(122, 162, 247)));
    assert_eq!(subject.spans[3].content.as_ref(), "Hello");
    assert!(compact.contains("From: Alex Sender\n"));
    assert!(!compact.contains("alex@example.org"));
    assert!(!compact.contains("Message-ID:"));
    for header in [
        "To: Recipient One, Recipient Two",
        "Cc: CC Person",
        "Bcc: BCC Person",
        "Subject: Hello",
        "Date: unknown",
    ] {
        assert!(compact.contains(header), "missing compact header: {header}");
    }
    for address in [
        "one@example.org",
        "two@example.org",
        "cc@example.org",
        "bcc@example.org",
    ] {
        assert!(!compact.contains(address), "leaked address: {address}");
        assert!(
            expanded.contains(address),
            "missing expanded address: {address}"
        );
    }
    assert!(expanded.contains("From: Alex Sender <alex@example.org>"));
    assert!(expanded.contains("Message-ID: <message@example.org>"));
}

#[test]
fn compact_recipients_support_quoted_commas_and_bare_addresses() {
    assert_eq!(
        super::compact_recipient_header(
            "\"Doe, Jane\" <jane@example.com>, bare@example.com, <only@example.com>"
        ),
        "Doe, Jane, bare@example.com, <only@example.com>"
    );
    assert_eq!(
        super::compact_recipient_header("Research Team <team@example.com>;"),
        "Research Team;"
    );
}

#[test]
fn missing_sender_name_keeps_address_even_when_compact() {
    assert_eq!(
        super::sender_header_value("", "nobody@example.org", false),
        "nobody@example.org"
    );
    assert_eq!(
        super::sender_header_value("Alex", "alex@example.org", false),
        "Alex"
    );
    assert_eq!(
        super::sender_header_value("Alex", "alex@example.org", true),
        "Alex <alex@example.org>"
    );
}

#[test]
fn message_attachment_subtitle_has_no_extra_indentation() {
    let names = vec!["config.example.toml".to_owned(), "LICENSE".to_owned()];
    assert_eq!(
        super::attachment_subtitle(&names),
        "config.example.toml · LICENSE"
    );
    assert_eq!(super::attachment_subtitle(&[]), "Attachment");
}

#[test]
fn composer_recipient_headers_wrap_without_truncating_or_losing_cursor() {
    use crate::app::{ComposeField, ComposeMode, Composer};
    let mut composer = Composer::new();
    composer.field = ComposeField::To;
    composer.mode = ComposeMode::Insert;
    composer.to =
        "Jane Doe <jane@example.org>, Björk <bjork@example.org>, Zoe <zoe@example.org>".into();
    composer.cursor = composer.to.chars().count();
    let theme = load_themes().into_iter().next().unwrap();
    let display =
        super::compose_header_display(ComposeField::To, "To", &composer.to, &composer, &theme, 24);
    assert!(display.lines.len() > 2);
    // Strip only layout indentation, never characters from the input.
    let mut reconstructed = String::new();
    for (row_number, line) in display.lines.iter().enumerate() {
        let text = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        if row_number == 0 {
            reconstructed.push_str(text.strip_prefix("▸ To: ").unwrap());
        } else {
            reconstructed.push_str(text.strip_prefix("      ").unwrap());
        }
    }
    assert_eq!(reconstructed, composer.to);
    assert!(display.cursor_row > 0);
    assert!(display.cursor_col < 24);
    for row in &display.lines {
        let text = row
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(
            UnicodeWidthStr::width(text.as_str()) <= 24,
            "overflow: {text:?}"
        );
    }
}

#[test]
fn composer_wrap_keeps_emoji_grapheme_intact() {
    use crate::app::{ComposeField, ComposeMode, Composer};
    let mut composer = Composer::new();
    composer.field = ComposeField::Subject;
    composer.mode = ComposeMode::Insert;
    composer.subject = "Hello 👨\u{200d}💻 Zoe".into();
    composer.cursor = composer.subject.chars().count();
    let theme = load_themes().into_iter().next().unwrap();
    let display = super::compose_header_display(
        ComposeField::Subject,
        "Subject",
        &composer.subject,
        &composer,
        &theme,
        15,
    );
    assert!(display.lines.len() >= 2);
    let rows = display
        .lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    assert!(rows.iter().any(|row| row.contains("👨\u{200d}💻")));
    assert!(
        rows.iter()
            .all(|row| UnicodeWidthStr::width(row.as_str()) <= 15)
    );
}

#[test]
fn compose_header_budget_preserves_body_space_and_shares_rows() {
    let heights = super::compose_header_heights([8, 7, 1, 2], 22, 2);
    assert!(heights.iter().all(|&height| height >= 1));
    assert!(heights.iter().copied().sum::<u16>() <= 16);
    assert!(heights[0] > 1);
    assert!(heights[1] > 1);
    assert_eq!(heights[2], 1);
}

#[test]
fn insert_cursor_does_not_insert_a_character_into_editor_spans() {
    use crate::app::{ComposeMode, Composer};
    let mut composer = Composer::new();
    composer.mode = ComposeMode::Insert;
    composer.cursor = 1;
    let theme = load_themes().into_iter().next().unwrap();
    let rendered = super::editor_spans("abc", &composer, true, &theme);
    assert_eq!(
        rendered
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>(),
        "abc"
    );
    let rendered = super::editor_text("abc", &composer, true, &theme, false);
    assert_eq!(
        rendered.lines[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>(),
        "abc"
    );
}

#[test]
fn notification_indicator_has_unicode_fallback_and_nerd_opt_in() {
    let config: crate::config::Config = toml::from_str(
        "[ui]\nnew_mail_notifications = true\nnotification_icon_style = \"unicode\"",
    )
    .unwrap();
    let app = crate::app::App::new(&config, vec![]);
    let theme = load_themes().into_iter().next().unwrap();
    assert!(super::notification_indicator(&app, &theme).0.contains('●'));
    let nerd_config: crate::config::Config =
        toml::from_str("[ui]\nnew_mail_notifications = true\nnotification_icon_style = \"nerd\"")
            .unwrap();
    let nerd_app = crate::app::App::new(&nerd_config, vec![]);
    assert!(
        super::notification_indicator(&nerd_app, &theme)
            .0
            .contains("󰂚")
    );
}

#[test]
fn quoted_patch_examples_are_not_tinted_like_active_diffs() {
    use super::{PatchLineKind, classify_patch_lines, diff_line_style};
    let theme = load_themes().into_iter().next().unwrap();
    let lines = [
        "On Tue, Takashi wrote:",
        "> > This results in -EIO.",
        "> ---",
        "> --",
        "> -EIO",
        "> diff --git a/card.c b/card.c",
        "> index 123..456 100644",
        "> --- a/card.c",
        "> +++ b/card.c",
        "> @@ -1,2 +1,2 @@",
        ">  context",
        "> -old",
        "> +new",
        "> This is ordinary follow-up prose, -EIO should stay plain.",
    ];
    let kinds = classify_patch_lines(&lines);
    assert!(kinds.iter().all(Option::is_none));
    // When a real, unquoted patch follows, it must still be recognized.
    let real_patch = [
        "diff --git a/a.c b/a.c",
        "--- a/a.c",
        "+++ b/a.c",
        "@@ -1 +1 @@",
        "-old",
        "+new",
    ];
    let real_kinds = classify_patch_lines(&real_patch);
    assert_eq!(real_kinds[0], Some(PatchLineKind::Meta));
    assert_eq!(real_kinds[3], Some(PatchLineKind::Hunk));
    assert_eq!(real_kinds[4], Some(PatchLineKind::Remove));
    assert_eq!(real_kinds[5], Some(PatchLineKind::Add));
    let add = diff_line_style(PatchLineKind::Add, &theme);
    let remove = diff_line_style(PatchLineKind::Remove, &theme);
    assert_ne!(add.fg, remove.fg);
    assert!(add.bg.is_some());
    assert!(remove.bg.is_some());
    assert_ne!(add.bg, remove.bg);
}

#[test]
fn quoted_patch_diff_mode_recognizes_only_structural_hunks() {
    use super::{PatchLineKind, classify_patch_lines_with_quotes};
    let lines = [
        "On Mon, Phillip wrote:",
        "> The command returned -EIO.",
        "> diff --git a/a.c b/a.c",
        "> index 0123..abcd 100644",
        "> --- a/a.c",
        "> +++ b/a.c",
        "> @@ -1,2 +1,2 @@",
        ">  context",
        "> -old",
        "> +new",
        ">> +not a hunk in another reply",
        "My response follows.",
        "+not a patch line",
    ];
    let in_conversation_mode = classify_patch_lines_with_quotes(&lines, false);
    assert!(in_conversation_mode.iter().all(Option::is_none));
    let in_diff_mode = classify_patch_lines_with_quotes(&lines, true);
    assert_eq!(in_diff_mode[1], None);
    assert_eq!(in_diff_mode[2], Some(PatchLineKind::Meta));
    assert_eq!(in_diff_mode[6], Some(PatchLineKind::Hunk));
    assert_eq!(in_diff_mode[7], None);
    assert_eq!(in_diff_mode[8], Some(PatchLineKind::Remove));
    assert_eq!(in_diff_mode[9], Some(PatchLineKind::Add));
    assert!(in_diff_mode[10..].iter().all(Option::is_none));
    // A hunk-only quotation from a review is also a valid diff fragment.
    let hunk_only = [
        "> @@ -3,2 +3,2 @@",
        ">  unchanged",
        "> -prior",
        "> +updated",
        "I agree with the change.",
    ];
    let kinds = classify_patch_lines_with_quotes(&hunk_only, true);
    assert_eq!(kinds[0], Some(PatchLineKind::Hunk));
    assert_eq!(kinds[1], None);
    assert_eq!(kinds[2], Some(PatchLineKind::Remove));
    assert_eq!(kinds[3], Some(PatchLineKind::Add));
    assert_eq!(kinds[4], None);
}

#[test]
fn quote_diff_toggle_colors_only_quoted_patch_content() {
    use super::{PatchLineKind, plain_reader_line, rich_html_line};
    use crate::model::{HtmlLine, HtmlSpan};
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .expect("TokyoNight theme");
    let view = ReaderView {
        cursor: 99,
        column: 0,
        visual: None,
        active: false,
        quoted_diff_highlighting: true,
        theme: &theme,
    };
    let line = plain_reader_line("> +added", 0, 1, 40, view, Some(PatchLineKind::Add), None);
    // The reader pads each visual row to its viewport width. Verify the
    // actual message text and the padding separately, rather than treating
    // the intentional trailing spaces as part of the quotation.
    let rendered = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>();
    assert_eq!(rendered.trim_end_matches(' '), "> +added");
    assert_eq!(rendered.chars().count(), 40);
    assert_eq!(line.spans[0].style.fg, Some(theme.visual));
    assert_eq!(line.spans[1].style.fg, Some(theme.unread));
    assert!(line.spans[1].style.bg.is_some());
    let plain_quote = plain_reader_line("> +mentioned in prose", 0, 1, 40, view, None, None);
    assert!(
        plain_quote
            .spans
            .iter()
            .all(|span| span.style.fg == Some(theme.visual))
    );
    assert!(plain_quote.spans.iter().all(|span| span.style.bg.is_none()));
    let html_line = HtmlLine {
        spans: vec![
            HtmlSpan {
                text: "> ".into(),
                style: HtmlSpanStyle::default(),
            },
            HtmlSpan {
                text: "-removed".into(),
                style: HtmlSpanStyle::default(),
            },
        ],
    };
    let rich = rich_html_line(
        &html_line,
        0,
        1,
        40,
        view,
        Some(PatchLineKind::Remove),
        None,
    );
    let rich_rendered = rich
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>();
    assert_eq!(rich_rendered.trim_end_matches(' '), "> -removed");
    assert_eq!(rich_rendered.chars().count(), 40);
    assert_eq!(rich.spans[0].style.fg, Some(theme.visual));
    assert_eq!(rich.spans[1].style.fg, Some(theme.error));
    assert!(rich.spans[1].style.bg.is_some());
}

#[test]
fn quoted_diff_state_does_not_leak_into_following_reply_text() {
    let lines = [
        "> diff --git a/a.c b/a.c",
        "> --- a/a.c",
        "> +++ b/a.c",
        "> @@ -1 +1 @@",
        "> -old",
        "Thanks for reviewing the patch.",
        "+not a code addition",
    ];
    assert!(
        super::classify_patch_lines(&lines)
            .iter()
            .all(Option::is_none)
    );
}

#[test]
fn quoted_plain_mail_colors_the_entire_reply_not_just_the_marker() {
    use super::{PatchLineKind, plain_reader_line, quoted_body_style};
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    for (depth, input) in [
        (1, "> This is Phillip's previous response."),
        (2, ">> Older response with -EIO."),
        (3, ">  > > Even older résumé and ✅."),
    ] {
        let rendered = plain_reader_line(
            input,
            0,
            3,
            72,
            ReaderView {
                cursor: 99,
                column: 0,
                visual: None,
                active: false,
                quoted_diff_highlighting: false,
                theme: &theme,
            },
            // A quote must not become a green diff even if a patch
            // classifier has recognized a previously quoted hunk.
            Some(PatchLineKind::Add),
            None,
        );
        assert_eq!(
            rendered
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            input,
        );
        let expected = quoted_body_style(depth, &theme).fg;
        assert!(
            rendered
                .spans
                .iter()
                .all(|s| s.style.fg == expected && s.style.bg.is_none()),
            "quote depth {depth} lost styling on part of the line"
        );
    }
    let unquoted_diff = plain_reader_line(
        "+actual addition",
        0,
        3,
        72,
        ReaderView {
            cursor: 99,
            column: 0,
            visual: None,
            active: false,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        Some(PatchLineKind::Add),
        None,
    );
    assert_eq!(unquoted_diff.spans[0].style.fg, Some(theme.unread));
    assert!(unquoted_diff.spans[0].style.bg.is_some());
}

#[test]
fn rich_html_quote_spanning_multiple_spans_keeps_whole_line_colored() {
    use super::{PatchLineKind, quoted_body_style, rich_html_line};
    use crate::model::{HtmlLine, HtmlSpan};
    use ratatui::style::Modifier;
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let line = HtmlLine {
        spans: vec![
            HtmlSpan {
                text: ">".into(),
                style: HtmlSpanStyle::default(),
            },
            HtmlSpan {
                text: "> From ".into(),
                style: HtmlSpanStyle::default(),
            },
            HtmlSpan {
                text: "Jérôme: quoted full text".into(),
                style: HtmlSpanStyle {
                    foreground: Some((255, 0, 0)),
                    bold: true,
                    ..Default::default()
                },
            },
        ],
    };
    let rendered = rich_html_line(
        &line,
        0,
        2,
        70,
        ReaderView {
            cursor: 99,
            column: 0,
            visual: None,
            active: false,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        Some(PatchLineKind::Remove),
        None,
    );
    let expected = quoted_body_style(2, &theme).fg;
    assert_eq!(
        rendered
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        ">> From Jérôme: quoted full text"
    );
    assert!(rendered.spans.iter().all(|span| span.style.fg == expected));
    assert!(rendered.spans.iter().all(|span| span.style.bg.is_none()));
    assert!(
        rendered.spans[0]
            .style
            .add_modifier
            .contains(Modifier::BOLD)
    );
}

#[test]
fn composer_quoted_attribution_keeps_depth_color() {
    use super::{editor_text, quoted_body_style};
    use crate::app::Composer;
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let mut composer = Composer::new();
    composer.body = "> On Mon, Phillip wrote:\n>> Earlier reply".to_string();
    let text = editor_text(&composer.body, &composer, false, &theme, false);
    for (depth, line) in text.lines.iter().enumerate() {
        let expected = quoted_body_style(depth + 1, &theme).fg;
        assert!(line.spans.iter().all(|s| s.style.fg == expected));
    }
}

#[test]
fn composer_quote_diff_mode_preserves_quote_markers_and_only_colors_patch_hunks() {
    use super::{PatchLineKind, diff_line_style, editor_text, quoted_body_style};
    use crate::app::{ComposeMode, Composer};
    let theme = load_themes()
        .into_iter()
        .find(|theme| theme.id == "tokyo-night")
        .unwrap();
    let mut composer = Composer::new();
    composer.mode = ComposeMode::Insert; // Do not mask text with the Normal block cursor.
    composer.body = "> @@ -1 +1 @@\n> -before\n> +after\n> plain prose".into();
    let conversation = editor_text(&composer.body, &composer, false, &theme, false);
    assert_eq!(conversation.lines.len(), 4);
    for line in &conversation.lines {
        assert!(line.spans.iter().all(|span| span.style.bg.is_none()));
        assert_eq!(line.spans[2].style.fg, quoted_body_style(1, &theme).fg);
    }
    let diff = editor_text(&composer.body, &composer, false, &theme, true);
    assert_eq!(
        diff.lines[0].spans[2].style.fg,
        diff_line_style(PatchLineKind::Hunk, &theme).fg
    );
    assert_eq!(
        diff.lines[1].spans[2].style.bg,
        diff_line_style(PatchLineKind::Remove, &theme).bg
    );
    assert_eq!(
        diff.lines[2].spans[2].style.bg,
        diff_line_style(PatchLineKind::Add, &theme).bg
    );
    assert_eq!(
        diff.lines[3].spans[2].style.fg,
        quoted_body_style(1, &theme).fg
    );
    // The leading '>' and the following space are still conversation styling.
    assert_eq!(
        diff.lines[1].spans[0].style.fg,
        quoted_body_style(1, &theme).fg
    );
    assert!(diff.lines[1].spans[0].style.bg.is_none());
}

#[test]
fn adjacent_unified_headers_allow_non_git_patches() {
    use super::{PatchLineKind, classify_patch_lines};
    let lines = [
        "--- a/foo",
        "+++ b/foo",
        "@@ -1 +1 @@",
        "-before",
        "+after",
        "--",
        "-EIO",
    ];
    let kinds = classify_patch_lines(&lines);
    assert_eq!(kinds[3], Some(PatchLineKind::Remove));
    assert_eq!(kinds[4], Some(PatchLineKind::Add));
    assert_eq!(kinds[5], None);
    assert_eq!(kinds[6], None);
}

#[test]
fn message_viewport_matches_full_height_scan() {
    // Reference: previous implementation, which scanned/allotted heights
    // for the entire mailbox on every terminal redraw.
    fn old_viewport(
        heights: &[usize],
        offset: usize,
        current: usize,
        height: usize,
    ) -> (usize, usize) {
        let mut start = offset.min(heights.len() - 1);
        if current < start {
            start = current;
        }
        let mut rows = heights[start..=current].iter().sum::<usize>();
        while start < current && rows > height {
            rows -= heights[start];
            start += 1;
        }
        let mut end = start;
        let mut used = 0;
        while end < heights.len() && used + heights[end] <= height {
            used += heights[end];
            end += 1;
        }
        if end == start {
            end = (start + 1).min(heights.len());
        }
        (start, end)
    }
    for mask in 0..256usize {
        let heights: Vec<_> = (0..8).map(|index| 1 + ((mask >> index) & 1)).collect();
        let visible: Vec<_> = (0..heights.len()).collect();
        for height in 1..=10 {
            for offset in 0..=heights.len() {
                for current in 0..heights.len() {
                    assert_eq!(
                        super::message_list_viewport(&visible, offset, current, height, |index| {
                            heights[index]
                        }),
                        old_viewport(&heights, offset, current, height),
                        "mask={mask} height={height} offset={offset} current={current}"
                    );
                }
            }
        }
    }
    assert_eq!(super::message_list_viewport(&[], 0, 0, 1, |_| 1), (0, 0));
}

#[test]
fn visual_mail_selection_uses_view_positions_without_repeated_searches() {
    let visible = [6, 2, 9, 1];
    assert_eq!(
        super::message_list_visual_range(&visible, Some(9), Some(1)),
        Some((1, 2))
    );
    assert_eq!(
        super::message_list_visual_range(&visible, Some(6), Some(3)),
        Some((0, 3))
    );
    assert_eq!(
        super::message_list_visual_range(&visible, Some(8), Some(1)),
        None
    );
    assert_eq!(
        super::message_list_visual_range(&visible, None, Some(1)),
        None
    );
}

#[test]
fn mail_list_borrows_unchanged_subjects_and_truncation() {
    use std::borrow::Cow;
    assert!(matches!(
        super::subject_for_list_cow("Hello 👋"),
        Cow::Borrowed(_)
    ));
    assert_eq!(super::subject_for_list_cow("❤️"), "❤\u{fe0e}");
    assert!(matches!(
        super::truncate_display_width_cow("Hello", 10),
        Cow::Borrowed(_)
    ));
    assert_eq!(super::truncate_display_width_cow("Hello", 4), "Hel…");
}

#[test]
fn relative_numbers_match_vim_style() {
    assert_eq!(relative_number(7, 7), "8");
    assert_eq!(relative_number(2, 7), "5");
    assert_eq!(relative_number(11, 7), "4");
}

#[test]
fn mailbox_rows_keep_counts_at_the_right_edge() {
    assert_eq!(
        mailbox_row_text("[Gmail]/Trash", "5", 20),
        "Trash              5"
    );
    assert_eq!(mailbox_row_text("INBOX", "", 10), "INBOX     ");
    assert_eq!(
        mailbox_row_text("[Google Mail]/Sent Mail", "", 12),
        "Sent Mail   "
    );
    assert_eq!(mailbox_row_text("Work/Trash", "", 12), "Work/Trash  ");
    let friendly = super::common::mailbox_display_name("[Gmail]/Sent Mail");
    let with_icon = format!("󰒊 {friendly}");
    assert_eq!(mailbox_row_text(&with_icon, "", 12), "󰒊 Sent Mail ");

}

#[test]
fn sender_foreground_does_not_override_terminal_theme() {
    let theme = load_themes().into_iter().next().expect("built-in theme");
    let style = HtmlSpanStyle {
        foreground: Some((255, 255, 255)),
        ..HtmlSpanStyle::default()
    };
    let rendered = rich_html_style(&style, "body text", &theme);
    assert_eq!(rendered, theme.text());
}

#[test]
fn browse_subject_requests_monochrome_only_for_text_capable_symbols() {
    assert_eq!(subject_for_list("❤️ Mail ☀️"), "❤\u{fe0e} Mail ☀\u{fe0e}");
    // Preserve emoji-only/wide glyphs and joined emoji. FE0E fallback
    // caused half-glyph clipping with the user's Apple Color Emoji font.
    assert_eq!(
        subject_for_list("👋 Welcome to KLIPY!"),
        "👋 Welcome to KLIPY!"
    );
    assert_eq!(
        subject_for_list("👨\u{200d}💻 Status"),
        "👨\u{200d}💻 Status"
    );
}

#[test]
fn emoji_subject_keeps_unclipped_grapheme() {
    let subject = subject_for_list("👋 Welcome to KLIPY!");
    let display = truncate_display_width(&subject, 25);
    assert_eq!(display, subject);
    assert!(UnicodeWidthStr::width(display.as_str()) <= 25);
}

#[test]
fn attachment_summary_wraps_and_clips_without_splitting_emoji() {
    let rows = super::clipped_wrap_text(
        "Attachments (4): a.txt · image👨\u{200d}💻.png · very-long-filename.pdf · z.zip",
        22,
        2,
    );
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| UnicodeWidthStr::width(row.as_str()) <= 22)
    );
    assert!(rows.last().unwrap().ends_with('…'));
    assert!(!rows.iter().any(|row| row.ends_with('\u{200d}')));
}

#[test]
fn compose_mode_badges_use_distinct_filled_colors() {
    use crate::app::ComposeMode;
    let theme = crate::theme::load_themes()
        .into_iter()
        .find(|t| t.id == "tokyo-night")
        .unwrap();
    let normal = super::compose_mode_colors(ComposeMode::Normal, &theme);
    let insert = super::compose_mode_colors(ComposeMode::Insert, &theme);
    let visual = super::compose_mode_colors(ComposeMode::Visual, &theme);
    assert_eq!(visual.0, theme.visual);
    assert_eq!(normal, (theme.accent, theme.selected_fg));
    assert_eq!(insert, (theme.unread, theme.selected_fg));
    assert_ne!(visual.0, normal.0);
    assert_ne!(visual.0, insert.0);
    assert_eq!(visual.1, theme.selected_fg);
}

#[test]
fn mode_badges_are_consistent_in_browser_contacts_and_compose() {
    for theme in load_themes() {
        assert_eq!(super::mode_style("NORMAL", &theme).bg, Some(theme.accent));
        assert_eq!(super::mode_style("VISUAL", &theme).bg, Some(theme.visual));
        assert_eq!(super::mode_style("SEARCH", &theme).bg, Some(theme.visual));
        assert_eq!(super::mode_style("INSERT", &theme).bg, Some(theme.unread));
        assert_eq!(
            super::compose_mode_style(crate::app::ComposeMode::Insert, &theme).bg,
            Some(theme.unread)
        );
    }
}

#[test]
fn browse_subject_truncation_never_splits_emoji_graphemes() {
    let subject = subject_for_list("Status 👨\u{200d}💻 complete");
    let truncated = truncate_display_width(&subject, 10);
    assert!(!truncated.ends_with('\u{200d}'));
    assert!(!truncated.ends_with('\u{fe0e}'));
    assert!(truncated.ends_with('…'));
    assert!(UnicodeWidthStr::width(truncated.as_str()) <= 10);
}

#[test]
fn reader_illuminate_finds_word_under_cursor() {
    assert_eq!(
        reader_word_at("alpha beta\nnext", 0, 7),
        Some("beta".to_owned())
    );
    assert_eq!(reader_word_at("alpha beta", 0, 5), None);
}

#[test]
fn reader_illuminate_matches_whole_words_only() {
    assert_eq!(
        word_match_ranges("word wordy word word_word", "word"),
        vec![(0, 4), (11, 15)]
    );
}

#[test]
fn reader_illuminate_uses_colorscheme_style_reference_highlight() {
    let theme = load_themes().into_iter().next().expect("theme");
    let fragments = super::reader_fragments(
        "word",
        theme.text(),
        0,
        4,
        1,
        ReaderView {
            cursor: 0,
            column: 0,
            visual: None,
            active: true,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        &[(0, 4)],
    );
    assert_eq!(fragments.len(), 1);
    assert!(
        !fragments[0]
            .style
            .add_modifier
            .contains(ratatui::style::Modifier::UNDERLINED)
    );
    assert_eq!(
        fragments[0].style.bg,
        Some(super::reader_illuminate_bg(&theme))
    );
    assert_eq!(fragments[0].style.fg, theme.text().fg);
}

#[test]
fn reader_illuminate_matches_tokyonight_reference_tone() {
    let mut theme = load_themes().into_iter().next().expect("theme");
    theme.popup_bg = Color::Rgb(36, 40, 59);
    theme.border = Color::Rgb(65, 72, 104);
    assert_eq!(super::reader_illuminate_bg(&theme), Color::Rgb(60, 66, 96));
}

#[test]
fn reader_cursor_stays_white_over_illuminated_word() {
    let theme = load_themes().into_iter().next().expect("theme");
    let fragments = super::reader_fragments(
        "word",
        theme.text(),
        0,
        4,
        0,
        ReaderView {
            cursor: 0,
            column: 0,
            visual: None,
            active: true,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        &[(0, 4)],
    );
    assert_eq!(fragments.len(), 2);
    assert_eq!(fragments[0].style.bg, Some(Color::White));
    assert_eq!(fragments[0].style.fg, Some(Color::Black));
    assert_eq!(
        fragments[1].style.bg,
        Some(super::reader_illuminate_bg(&theme))
    );
}

#[test]
fn reader_cursor_remains_visible_on_blank_lines() {
    let theme = load_themes().into_iter().next().expect("theme");
    let mut spans = Vec::new();
    pad_reader_line(
        &mut spans,
        0,
        8,
        2,
        ReaderView {
            cursor: 2,
            column: 0,
            visual: None,
            active: true,
            quoted_diff_highlighting: false,
            theme: &theme,
        },
        None,
    );

    assert!(!spans.is_empty());
    assert_eq!(spans[0].content.as_ref(), " ");
    assert_eq!(spans[0].style.bg, Some(Color::White));
    assert_eq!(spans[0].style.fg, Some(Color::Black));
}

#[test]
fn quoted_diff_context_survives_trimmed_blank_lines_in_later_files() {
    use super::{PatchLineKind, classify_patch_lines_with_quotes};
    let lines = [
        "> diff --git a/efi.c b/efi.c",
        "> --- a/efi.c",
        "> +++ b/efi.c",
        "> @@ -1,2 +1,3 @@",
        ">  * existing comment",
        "> + * added comment",
        ">  */",
        "> diff --git a/tpm.c b/tpm.c",
        "> index 73f001114732..b8183bfdbaa3 100644",
        "> --- a/tpm.c",
        "> +++ b/tpm.c",
        "> @@ -96,7 +96,7 @@ static void efi_retrieve_tcg2_eventlog(int version, efi_physical_addr_t log_loca",
        ">         }",
        ">",
        ">         /* Allocate space for the logs and copy them. */",
        "> -       status = efi_bs_call(allocate_pool, EFI_ACPI_RECLAIM_MEMORY,",
        "> +       status = efi_bs_call(allocate_pool, EFI_LOADER_DATA,",
        ">                              sizeof(*log_tbl) + log_size, (void **)&log_tbl);",
        "> ",
        ">         if (status != EFI_SUCCESS) {",
        "> --",
        "> 2.56.1.750.gf70dc682cf-goog",
        "> +this is prose, not a patch addition",
        "Thanks for the patch!",
    ];
    let kinds = classify_patch_lines_with_quotes(&lines, true);
    assert_eq!(kinds[5], Some(PatchLineKind::Add));
    assert_eq!(kinds[11], Some(PatchLineKind::Hunk));
    assert_eq!(kinds[15], Some(PatchLineKind::Remove));
    assert_eq!(kinds[16], Some(PatchLineKind::Add));
    assert!(kinds[20..].iter().all(Option::is_none));
    assert!(
        classify_patch_lines_with_quotes(&lines, false)
            .iter()
            .all(Option::is_none)
    );
}

#[test]
fn diff_background_fills_physical_rows_with_tabs_unicode_and_word_wrap() {
    use super::{
        PatchLineKind, diff_background_rows, diff_line_style, paint_diff_background_rows,
        plain_reader_line, rich_html_line,
    };
    use crate::model::{HtmlLine, HtmlSpan};
    use ratatui::{
        Terminal,
        backend::TestBackend,
        text::Line,
        widgets::{Paragraph, Wrap},
    };
    let theme = load_themes()
        .into_iter()
        .find(|t| t.id == "tokyo-night")
        .unwrap();
    let width = 32u16;
    let view = ReaderView {
        cursor: 0,
        column: 0,
        visual: None,
        active: true,
        quoted_diff_highlighting: true,
        theme: &theme,
    };
    for html in [false, true] {
        let mut lines = vec![Line::raw("header")];
        for (index, (kind, text)) in [
            (
                PatchLineKind::Add,
                ">> +\tnew words with 漢字 and long trailing words",
            ),
            (
                PatchLineKind::Remove,
                ">> -\told words with 漢字 and long trailing words",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let index = index + 1;
            let line = if html {
                let source = HtmlLine {
                    spans: vec![HtmlSpan {
                        text: text.to_owned(),
                        style: Default::default(),
                    }],
                };
                rich_html_line(
                    &source,
                    index,
                    4,
                    usize::from(width - 5),
                    view,
                    Some(kind),
                    None,
                )
            } else {
                plain_reader_line(
                    text,
                    index,
                    4,
                    usize::from(width - 5),
                    view,
                    Some(kind),
                    None,
                )
            };
            assert_eq!(line.style.bg, diff_line_style(kind, &theme).bg);
            lines.push(line);
        }
        lines.push(Line::raw("ordinary prose"));
        let backgrounds = diff_background_rows(&lines, width, true);
        assert_eq!(backgrounds.len(), 2);
        assert!(backgrounds.iter().all(|&(_, height, _)| height > 1));
        // Check the actual terminal cells, not just the styles of the spans.
        for scroll in [0usize, 1] {
            let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
            let mut visible_edges = Vec::new();
            terminal
                .draw(|frame| {
                    let area = frame.area();
                    frame.render_widget(
                        Paragraph::new(lines.clone())
                            .style(theme.text())
                            .wrap(Wrap { trim: false })
                            .scroll((scroll as u16, 0)),
                        area,
                    );
                    paint_diff_background_rows(frame, area, scroll, &backgrounds);
                    let buffer = frame.buffer_mut();
                    for &(start, height, bg) in &backgrounds {
                        for row in start.max(scroll)..start + height {
                            let y = (row - scroll) as u16;
                            // Check the physical edge in the actual rendered frame,
                            // including the continuation cell of a wide grapheme.
                            assert_eq!(
                                buffer[(width - 1, y)].bg,
                                bg,
                                "frame: HTML={html}, scroll={scroll}, row={row}"
                            );
                            // Ratatui's terminal diff does not emit a separate cell
                            // for the trailing half of a wide glyph. TestBackend
                            // can therefore leave that cell Reset even though the
                            // terminal paints it with the leading glyph's style.
                            // Walk the rendered glyphs to find the one covering the
                            // final column. For real padding this is the final cell.
                            let mut x = 0u16;
                            while x < width - 1 {
                                let cells = UnicodeWidthStr::width(buffer[(x, y)].symbol()).max(1);
                                let next = usize::from(x).saturating_add(cells);
                                if next >= usize::from(width) {
                                    break;
                                }
                                x = next as u16;
                            }
                            visible_edges.push((x, y, bg));
                        }
                    }
                })
                .unwrap();
            let buffer = terminal.backend().buffer();
            for (x, y, bg) in visible_edges {
                assert_eq!(
                    buffer[(x, y)].bg,
                    bg,
                    "backend: HTML={html}, scroll={scroll}, x={x}, row={y}"
                );
            }
            let (start, height, _) = backgrounds[1];
            assert_eq!(
                buffer[(width - 1, (start + height - scroll) as u16)].bg,
                Color::Reset
            );
        }
    }
}

#[test]
fn incoming_reader_current_number_tracks_visual_mode_in_both_representations() {
    use super::{plain_reader_line, rich_html_line};
    use crate::app::{ReaderPosition, ReaderSelection};
    use crate::model::{HtmlLine, HtmlSpan};
    let theme = load_themes()
        .into_iter()
        .find(|t| t.id == "tokyo-night")
        .unwrap();
    let html = HtmlLine {
        spans: vec![HtmlSpan {
            text: "hello world".into(),
            style: Default::default(),
        }],
    };
    let pos = ReaderPosition { line: 1, column: 0 };
    for visual in [
        None,
        Some(ReaderSelection {
            start: pos,
            end: pos,
        }),
        None,
    ] {
        let view = ReaderView {
            cursor: 1,
            column: 0,
            visual,
            active: true,
            quoted_diff_highlighting: true,
            theme: &theme,
        };
        let expected = if visual.is_some() {
            theme.visual
        } else {
            theme.accent
        };
        for line in [
            plain_reader_line("hello world", 1, 3, 40, view, None, None),
            rich_html_line(&html, 1, 3, 40, view, None, None),
        ] {
            assert_eq!(line.spans[0].content.as_ref(), "   2 ");
            assert_eq!(line.spans[0].style.fg, Some(expected));
        }
        let relative = plain_reader_line("other line", 0, 3, 40, view, None, None);
        assert_eq!(relative.spans[0].style.fg, Some(theme.muted));
    }
}

#[test]
fn diff_background_fill_preserves_explicit_cursor_and_selection_styles() {
    use super::paint_diff_background_rows;
    use ratatui::{
        Terminal,
        backend::TestBackend,
        text::{Line, Span},
        widgets::Paragraph,
    };
    let theme = load_themes()
        .into_iter()
        .find(|t| t.id == "tokyo-night")
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(12, 3)).unwrap();
    let bg = Color::Rgb(64, 78, 70);
    terminal
        .draw(|frame| {
            let area = frame.area();
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("a", super::reader_cursor_style()),
                    Span::styled("b", theme.visual_selection(theme.text())),
                    Span::styled("c", theme.text().bg(bg)),
                ])),
                area,
            );
            paint_diff_background_rows(frame, area, 0, &[(0, 1, bg)]);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(0, 0)].bg, Color::White);
    assert_eq!(buffer[(1, 0)].bg, theme.visual_selection_bg);
    assert_eq!(buffer[(2, 0)].bg, bg);
    assert_eq!(buffer[(11, 0)].bg, bg);
    assert_eq!(buffer[(11, 1)].bg, Color::Reset);
}

#[test]
fn visual_text_selection_never_colors_reader_padding() {
    use super::{
        PatchLineKind, diff_background_rows, diff_line_style, paint_diff_background_rows,
        plain_reader_line, rich_html_line,
    };
    use crate::app::{ReaderPosition, ReaderSelection};
    use crate::model::{HtmlLine, HtmlSpan};
    use ratatui::{
        Terminal,
        backend::TestBackend,
        widgets::{Paragraph, Wrap},
    };
    let theme = load_themes()
        .into_iter()
        .find(|t| t.id == "tokyo-night")
        .unwrap();
    let width = 36u16;
    let texts = ["alpha beta", "> +new code", "", "omega"];
    for html in [false, true] {
        for linewise in [false, true] {
            for reverse in [false, true] {
                let selection = ReaderSelection {
                    start: ReaderPosition {
                        line: 0,
                        column: if linewise { 0 } else { 2 },
                    },
                    end: ReaderPosition {
                        line: 3,
                        column: if linewise { usize::MAX } else { 2 },
                    },
                };
                let view = ReaderView {
                    cursor: if reverse { 0 } else { 3 },
                    column: 2,
                    visual: Some(selection),
                    active: true,
                    quoted_diff_highlighting: true,
                    theme: &theme,
                };
                let lines: Vec<_> = texts
                    .iter()
                    .enumerate()
                    .map(|(index, text)| {
                        let kind = (index == 1).then_some(PatchLineKind::Add);
                        let content_width = usize::from(width - 5);
                        if html {
                            // Exercise selection spanning multiple HTML style spans.
                            let spans = text
                                .chars()
                                .map(|ch| HtmlSpan {
                                    text: ch.to_string(),
                                    style: Default::default(),
                                })
                                .collect();
                            rich_html_line(
                                &HtmlLine { spans },
                                index,
                                texts.len(),
                                content_width,
                                view,
                                kind,
                                None,
                            )
                        } else {
                            plain_reader_line(
                                text,
                                index,
                                texts.len(),
                                content_width,
                                view,
                                kind,
                                None,
                            )
                        }
                    })
                    .collect();
                let diff_rows = diff_background_rows(&lines, width, true);
                let mut terminal = Terminal::new(TestBackend::new(width, 5)).unwrap();
                terminal
                    .draw(|frame| {
                        let area = frame.area();
                        frame.render_widget(
                            Paragraph::new(lines)
                                .style(theme.text())
                                .wrap(Wrap { trim: false }),
                            area,
                        );
                        paint_diff_background_rows(frame, area, 0, &diff_rows);
                        let buffer = frame.buffer_mut();
                        for (index, text) in texts.iter().enumerate() {
                            let expected = selection.columns_for_line(index, text.len());
                            let y = index as u16;
                            for col in 0..usize::from(width - 5) {
                                let bg = buffer[(5 + col as u16, y)].bg;
                                if index == view.cursor && col == view.column {
                                    assert_eq!(bg, Color::White);
                                } else if expected
                                    .is_some_and(|(start, end)| (start..=end).contains(&col))
                                {
                                    assert_eq!(
                                        bg, theme.visual_selection_bg,
                                        "selected: row={index}, col={col}"
                                    );
                                } else {
                                    assert_ne!(
                                        bg, theme.visual_selection_bg,
                                        "padding/unselected: row={index}, col={col}"
                                    );
                                }
                            }
                        }
                        // A selected addition still has a semantic diff background
                        // after its last character, not the Visual selection color.
                        assert_eq!(
                            Some(buffer[(width - 1, 1)].bg),
                            diff_line_style(PatchLineKind::Add, &theme).bg
                        );
                        assert_eq!(buffer[(width - 1, view.cursor as u16)].bg, Color::Reset);
                    })
                    .unwrap();
            }
        }
    }
}

#[test]
fn visual_selection_preserves_composer_and_reader_syntax_in_all_themes() {
    use crate::app::{ComposeField, Composer, ReaderPosition, ReaderSelection};
    use ratatui::style::{Modifier, Style};
    for theme in load_themes() {
        let mut composer = Composer::new();
        composer.field = ComposeField::Body;
        composer.body = "> @@ -1 +1 @@\n> -before\n> +after\n> ordinary quote".into();
        let original = super::editor_text(&composer.body, &composer, false, &theme, true);
        composer.mode = ComposeMode::Visual;
        composer.visual_anchor = Some(0);
        composer.cursor = composer.body.chars().count();
        let selected = super::editor_text(&composer.body, &composer, true, &theme, true);
        for (base, visual) in original.lines.iter().zip(&selected.lines) {
            for (base, visual) in base.spans.iter().zip(&visual.spans) {
                assert_eq!(visual.style, theme.visual_selection(base.style));
            }
        }
        assert_eq!(
            selected
                .lines
                .last()
                .unwrap()
                .spans
                .last()
                .unwrap()
                .style
                .bg,
            Some(Color::White)
        );

        let view = ReaderView {
            cursor: 1,
            column: 0,
            visual: Some(ReaderSelection {
                start: ReaderPosition { line: 0, column: 0 },
                end: ReaderPosition { line: 1, column: 0 },
            }),
            active: true,
            quoted_diff_highlighting: true,
            theme: &theme,
        };
        for fg in [theme.unread, theme.error, theme.visual, theme.accent] {
            // Same span overlay used by both the plain and HTML reader paths.
            let base = Style::default()
                .fg(fg)
                .add_modifier(Modifier::UNDERLINED | Modifier::ITALIC);
            let spans = super::reader_fragments("link", base, 0, 4, 0, view, &[]);
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].style, theme.visual_selection(base));
        }
    }
}

#[test]
fn visual_cursor_line_preserves_diff_background_and_blank_cursor_in_all_themes() {
    use super::{PatchLineKind, diff_line_style, plain_reader_line};
    use crate::app::{ReaderPosition, ReaderSelection};
    for theme in load_themes() {
        let position = ReaderPosition { line: 0, column: 0 };
        let mut view = ReaderView {
            cursor: 0,
            column: 0,
            visual: Some(ReaderSelection {
                start: position,
                end: position,
            }),
            active: true,
            quoted_diff_highlighting: true,
            theme: &theme,
        };
        for kind in [PatchLineKind::Add, PatchLineKind::Remove] {
            let line = plain_reader_line("+ example", 0, 1, 30, view, Some(kind), None);
            let bg = diff_line_style(kind, &theme).bg;
            assert_eq!(line.style.bg, bg);
            assert_eq!(line.spans.last().unwrap().style.bg, bg);
            assert_eq!(line.spans[0].style.fg, Some(theme.visual));
            assert_eq!(line.spans[1].style.bg, Some(Color::White));
        }
        let blank = plain_reader_line("", 0, 1, 30, view, None, None);
        assert_eq!(blank.spans[1].style.bg, Some(Color::White));
        assert_eq!(blank.spans.last().unwrap().style.bg, None);
        view.visual = None;
        let normal = plain_reader_line("", 0, 1, 30, view, None, None);
        assert_eq!(normal.spans.last().unwrap().style.bg, Some(theme.popup_bg));
    }
}

#[test]
fn compose_visual_removes_current_line_background_but_keeps_cursor() {
    use crate::app::{App, ComposeField, Composer};
    use ratatui::{Terminal, backend::TestBackend};

    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = App::new(&config, vec![]);
    app.setup = None;
    let mut composer = Composer::new();
    composer.field = ComposeField::Body;
    composer.body = "VISUAL_SENTINEL\nsecond row".into();
    composer.mode = ComposeMode::Visual;
    composer.visual_anchor = Some(0);
    composer.cursor = 1;
    app.composer = Some(composer);
    let theme = app.theme().clone();
    let mut terminal = Terminal::new(TestBackend::new(80, 30)).unwrap();
    terminal
        .draw(|frame| {
            super::draw_composer(frame, &mut app);
            let area = frame.area();
            let buffer = frame.buffer_mut();
            let (x, y) = (0..area.height)
                .find_map(|y| {
                    let row = (0..area.width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>();
                    row.find("VISUAL_SENTINEL")
                        .map(|byte| (UnicodeWidthStr::width(&row[..byte]) as u16, y))
                })
                .expect("compose body");
            assert_eq!(buffer[(x, y)].symbol(), "V");
            assert_eq!(buffer[(x + 1, y)].symbol(), "I");
            assert_eq!(buffer[(x + 2, y)].symbol(), "S");
            assert_eq!(buffer[(x, y)].bg, theme.visual_selection_bg);
            assert_eq!(buffer[(x + 1, y)].bg, Color::White);
            assert_eq!(buffer[(x + 2, y)].bg, Color::Reset);
            assert_eq!(buffer[(x + 25, y)].bg, Color::Reset);
        })
        .unwrap();
}
