//! Compact scheduling dialogs, with keyboard instructions in the shared help palette.
use super::*;
use chrono::{Datelike, Days};
use crate::app::ScheduleStage;

pub(super) fn draw_schedule(frame: &mut Frame<'_>, app: &App) {
    let Some(dialog) = &app.schedule_input else { return; };
    let theme = app.theme();
    let format = if app.military_time { "%H:%M" } else { "%I:%M %p" };
    let wide = frame.area().width >= 44;
    let (title, width, content_height) = match dialog.stage {
        ScheduleStage::Presets => (" Schedule Send · ? ", 51, 4),
        ScheduleStage::Custom => (" Pick Date & Time · ? ", 48, if wide { 8 } else { 10 }),
        ScheduleStage::Confirm => (" Confirm Scheduled Send · ? ", 52, 4),
    };
    let error_height = u16::from(dialog.error.is_some());
    let area = centered_fixed_rect(frame.area(), width, content_height + error_height + 4);
    let inner = popup_inner(frame, theme, area, title, theme.accent());
    if inner.height < 4 || inner.width < 12 { return; }
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(error_height), Constraint::Length(2)]).split(inner);
    let labels = match dialog.stage {
        ScheduleStage::Presets => {
            // Prefer a single aligned row per preset; narrow terminals retain the
            // descriptive label and a concise time rather than wrapping the cells.
            let date_format = if inner.width >= 42 { format!("%a, %b %d · {format}") } else { format.to_owned() };
            let rows = dialog.presets.iter().enumerate().map(|(i, (label, date))| {
                Row::new(vec![Cell::from(*label), Cell::from(date.format(&date_format).to_string())])
                    .style(if dialog.selected == i { theme.selected() } else { theme.text() })
            }).chain(std::iter::once(Row::new(["Pick Date & Time", ""])
                .style(if dialog.selected == 3 { theme.selected() } else { theme.text() })));
            frame.render_widget(Table::new(rows, [Constraint::Percentage(55), Constraint::Percentage(45)]).column_spacing(1), chunks[0]);
            (" Select (Enter) ", " Edit (Esc) ")
        }
        ScheduleStage::Custom => {
            let date = dialog.custom_time.date();
            let first = date.with_day(1).expect("month has first day");
            let start = first.weekday().num_days_from_monday();
            let mut weeks = vec![Line::styled(date.format("%B %Y").to_string(), theme.accent()),
                Line::styled("Mo Tu We Th Fr Sa Su", theme.muted())];
            for week in 0..6 {
                let mut spans = Vec::new();
                for day in 0..7 {
                    let offset = week * 7 + day;
                    let current = if offset < start { None } else { first.checked_add_days(Days::new(u64::from(offset - start))) };
                    if day != 0 { spans.push(Span::raw(" ")); }
                    if let Some(current) = current.filter(|d| d.month() == date.month()) {
                        spans.push(Span::styled(format!("{:>2}", current.day()),
                            if current == date { theme.selected() } else { theme.text() }));
                    } else { spans.push(Span::raw("  ")); }
                }
                weeks.push(Line::from(spans));
            }
            let fields = [
                Line::styled(format!("‹ {} ›", date.format("%b-%d-%Y")), if !dialog.time_field { theme.selected() } else { theme.text() }),
                Line::styled(format!("‹ {} ›", dialog.custom_time.format(format)), if dialog.time_field { theme.selected() } else { theme.text() }),
            ];
            let panels = if inner.width >= 42 {
                Layout::horizontal([Constraint::Length(22), Constraint::Min(1)]).split(chunks[0])
            } else {
                Layout::vertical([Constraint::Min(1), Constraint::Length(2)]).split(chunks[0])
            };
            // Never wrap an arrow onto a separate row. On narrow screens the
            // two controls sit under the calendar instead of beside it.
            frame.render_widget(Paragraph::new(weeks), panels[0]);
            frame.render_widget(Paragraph::new(fields.to_vec()), panels[1]);
            (" Schedule (Enter) ", " Edit (Esc) ")
        }
        ScheduleStage::Confirm => {
            let zone = std::env::var("TZ").ok().filter(|value| !value.is_empty())
                .or_else(|| iana_time_zone::get_timezone().ok()).unwrap_or_else(|| "Local time".to_owned()).replace('_', " ");
            frame.render_widget(Paragraph::new(vec![
                Line::styled(dialog.custom_time.format("%A, %B %d, %Y").to_string(), theme.accent()),
                Line::styled(dialog.custom_time.format(format).to_string(), theme.text()),
                Line::styled(zone, theme.muted()),
                Line::styled("jerc must be running to deliver.", theme.muted()),
            ]), chunks[0]);
            (" Confirm (Enter) ", " Edit (Esc) ")
        }
    };
    if let Some(error) = &dialog.error {
        frame.render_widget(Paragraph::new(error.as_str()).style(theme.error()), chunks[1]);
    }
    let labels = if inner.width < 39 {
        (match dialog.stage { ScheduleStage::Presets => " Select ", ScheduleStage::Custom => " Schedule ", ScheduleStage::Confirm => " Confirm " }, " Edit (Esc) ")
    } else { labels };
    draw_action_buttons(frame, theme, chunks[2], setup_button_style(theme), theme.current_line(), labels);
    if dialog.help {
        let entries = dialog.help_entries();
        let matches = ranked_help_matches(entries, &dialog.help_query);
        draw_help_palette(frame, theme, " Scheduling keybindings ", entries, &dialog.help_query,
            &matches, (dialog.help_selected, dialog.help_scroll));
    }
}

pub(super) fn draw_scheduled_email(frame: &mut Frame<'_>, app: &mut App) {
    let theme = app.theme().clone();
    let mode = app.visual_selection_style;
    let area = centered_rect(frame.area(), 100, 70);
    let inner = popup_inner(frame, &theme, area, " Scheduled Email · ? ", theme.accent());
    if inner.height < 3 { return; }
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let detail = app.scheduled_view.as_ref().is_some_and(|view| view.detail);
    if detail {
        let scroll = app.scheduled_view.as_ref().map_or(0, |view| view.detail_scroll);
        if let Some(message) = app.scheduled_message() {
            let due = app.scheduled_view.as_ref().and_then(|view| view.rows.get(view.selected))
                .map_or("", |row| row.date.as_str());
            let mut lines = vec![
                Line::styled(format!("Scheduled: {due}"), theme.accent()),
                Line::styled(format!("From: {}", message.from), theme.text()),
                Line::styled(format!("To: {}", message.to), theme.text()),
                Line::styled(format!("Cc: {}", message.cc), theme.text()),
                Line::styled(format!("Bcc: {}", message.bcc), theme.text()),
                Line::styled(format!("Subject: {}", message.subject), theme.accent()),
                Line::styled(format!("Attachments: {}", message.attachments.len()), theme.muted()),
                Line::raw(""),
            ];
            lines.extend(message.body.lines().map(Line::raw));
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((scroll, 0)), chunks[0]);
        } else {
            frame.render_widget(Paragraph::new("This email is no longer waiting."), chunks[0]);
        }
    }
    let Some(view) = app.scheduled_view.as_mut() else { return; };
    view.height = usize::from(chunks[0].height.max(1));
    if !detail {
        view.scroll = crate::app::navigation::reveal_row(view.scroll, view.selected, view.height,
            view.rows.len().saturating_sub(view.height), 3);
        let number_width = usize::from(relative_number_width(view.rows.len()));
        let rows = view.rows.iter().enumerate().skip(view.scroll).take(view.height).map(|(index, row)| {
            let number = relative_number(index, view.selected);
            Row::new(vec![Cell::from(format!(" {number:>number_width$}")), Cell::from(""),
                Cell::from(row.sender.as_str()), Cell::from(row.subject.as_str()), Cell::from(row.date.as_str())])
                .style(browser_row_style(&theme, mode, false, false, index == view.selected, false))
        });
        let mut columns = mail_columns(view.rows.len(), chunks[0].width);
        columns[4] = Constraint::Length(if chunks[0].width >= 54 { 17 } else { 9 });
        frame.render_widget(Table::new(rows, columns).column_spacing(1), chunks[0]);
    }
    let guidance = if view.confirm { vec![("Enter", " discard  "), ("Esc", " keep")] }
        else if detail { vec![("↑↓", " scroll  "), ("Esc", " back  "), ("?", " help")] }
        else { vec![("↑↓", " select  "), ("Enter", " view  "), ("d", " cancel  "), ("Esc", " close")] };
    let spans = guidance.into_iter().flat_map(|(key, caption)| [
        Span::styled(key, theme.accent().add_modifier(Modifier::BOLD)), Span::styled(caption, theme.muted())
    ]).collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Line::from(spans)), chunks[1]);
    if view.confirm {
        draw_short_confirmation(frame, &theme, 48, " Discard Scheduled Email ",
            "Cancel and discard this unsent email?", Style::default().fg(theme.warning), true);
    }
    if view.help {
        let entries = crate::app::SCHEDULED_HELP;
        let matches = ranked_help_matches(entries, &view.help_query);
        draw_help_palette(frame, &theme, " Scheduled Email keybindings ", entries, &view.help_query, &matches,
            (view.help_selected, view.help_scroll));
    }
}
