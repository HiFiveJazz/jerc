//! Schedule dialogs share the application's regular confirmation buttons.
use super::*;
use chrono::{Datelike, Days, Local, TimeZone};
use crate::app::ScheduleStage;

pub(super) fn draw_schedule(frame: &mut Frame<'_>, app: &App) {
    let Some(dialog) = &app.schedule_input else { return; };
    let theme = app.theme();
    let format = if app.military_time { "%H:%M" } else { "%I:%M %p" };
    let area = centered_rect(frame.area(), 76, 70);
    let title = match dialog.stage {
        ScheduleStage::Presets => " Schedule send ",
        ScheduleStage::Custom => " Pick date & time ",
        ScheduleStage::Confirm => " Confirm scheduled send ",
    };
    let inner = popup_inner(frame, theme, area, title, theme.accent());
    if inner.height < 5 || inner.width < 18 { return; }
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(2)]).split(inner);
    let labels = match dialog.stage {
        ScheduleStage::Presets => {
            let rows = dialog.presets.iter().enumerate().map(|(i, (label, date))| {
                Row::new(vec![Cell::from(*label),
                    Cell::from(date.format(&format!("%a, %b %d · {format}")).to_string())])
                    .style(if dialog.selected == i { theme.selected() } else { theme.text() })
            }).chain(std::iter::once(Row::new(["Pick date & time", ""])
                .style(if dialog.selected == 3 { theme.selected() } else { theme.text() })));
            frame.render_widget(Table::new(rows, [Constraint::Percentage(49), Constraint::Percentage(51)]), chunks[0]);
            (" Select (Enter) ", " Edit (Esc) ")
        }
        ScheduleStage::Custom => {
            let panels = Layout::horizontal([Constraint::Percentage(49), Constraint::Percentage(51)]).split(chunks[0]);
            let date = dialog.custom_time.date();
            let first = date.with_day(1).expect("month has first day");
            let start = first.weekday().num_days_from_monday();
            let mut weeks = vec![Line::styled(date.format("%B %Y").to_string(), theme.accent()),
                Line::styled(" Mo Tu We Th Fr Sa Su", theme.muted())];
            for week in 0..6 {
                let mut spans = Vec::new();
                for day in 0..7 {
                    let offset = week * 7 + day;
                    let current = if offset < start { None } else { first.checked_add_days(Days::new(u64::from(offset - start))) };
                    if let Some(current) = current.filter(|d| d.month() == date.month()) {
                        spans.push(Span::styled(format!(" {:>2}", current.day()),
                            if current == date { theme.selected() } else { theme.text() }));
                    } else {
                        spans.push(Span::raw("   "));
                    }
                }
                weeks.push(Line::from(spans));
            }
            frame.render_widget(Paragraph::new(weeks), panels[0]);
            let fields = vec![
                Line::styled(format!("‹  {}  ›", date.format("%b-%d-%Y")), if !dialog.time_field { theme.selected() } else { theme.text() }),
                Line::styled(format!("‹  {}  ›", dialog.custom_time.format(format)), if dialog.time_field { theme.selected() } else { theme.text() }),
                Line::raw(""),
                Line::styled("h/l day or minute", theme.muted()),
                Line::styled("H/L month or hour", theme.muted()),
                Line::styled("j/k field · Space +12h", theme.muted()),
            ];
            frame.render_widget(Paragraph::new(fields).wrap(Wrap { trim: false }), panels[1]);
            (" Schedule (Enter) ", " Edit (Esc) ")
        }
        ScheduleStage::Confirm => {
            let timezone = Local.from_local_datetime(&dialog.custom_time).single()
                .map_or_else(|| "local time".into(), |time| time.format("%Z (UTC%:z)").to_string());
            frame.render_widget(Paragraph::new(vec![
                Line::styled("Send this message at:", theme.text()),
                Line::styled(dialog.custom_time.format(&format!("%a, %b %d, %Y  {format}")).to_string(), theme.accent()),
                Line::styled(timezone, theme.muted()),
                Line::raw(""),
                Line::styled("jerc must be running and connected to deliver.", theme.muted()),
            ]).wrap(Wrap { trim: false }), chunks[0]);
            (" Confirm (Enter) ", " Edit (Esc) ")
        }
    };
    if let Some(error) = &dialog.error {
        frame.render_widget(Paragraph::new(error.as_str()).style(theme.error()), chunks[1]);
    }
    draw_action_buttons(frame, theme, chunks[2], setup_button_style(theme), theme.current_line(), labels);
}
