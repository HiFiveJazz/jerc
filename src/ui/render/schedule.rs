//! Compact scheduling dialogs, with keyboard instructions in the shared help palette.
use super::*;
use chrono::{Datelike, Days, NaiveTime, Timelike};
use crate::app::ScheduleStage;

pub(super) fn draw_schedule(frame: &mut Frame<'_>, app: &App) {
    let Some(dialog) = &app.schedule_input else { return; };
    let theme = app.theme();
    let format = if app.military_time { "%H:%M" } else { "%I:%M %p" };
    let wide = frame.area().width >= 41;
    let error_height = u16::from(dialog.error.is_some());
    let room_for_clock = wide && frame.area().height >= CLOCK_HEIGHT + 7 + error_height;
    let custom_height = if room_for_clock { CLOCK_HEIGHT + 4 } else if wide { 8 } else { 10 };
    let (title, width, content_height) = match dialog.stage {
        ScheduleStage::Presets => (" Schedule Send ", 51, 4),
        ScheduleStage::Custom => (" Pick Date & Time ", 43, custom_height),
        ScheduleStage::Confirm => (" Confirm Scheduled Send ", 48, 4),
    };
    let area = centered_fixed_rect(frame.area(), width, content_height + error_height + 4);
    let inner = popup_inner(frame, theme, area, title, theme.accent());
    if inner.height < 4 || inner.width < 12 { return; }
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(error_height), Constraint::Length(2)]).split(inner);
    let labels = match dialog.stage {
        ScheduleStage::Presets => {
            // Prefer a single aligned row per preset; narrow terminals retain the
            // descriptive label and a concise time rather than wrapping the cells.
            let date_format = if inner.width >= 47 { format!("%a, %b %d · {format}") } else if inner.width >= 35 { format!("%b %d {format}") } else { format.to_owned() };
            let time_width = dialog.custom_time.format(&date_format).to_string().chars().count() as u16;
            let rows = dialog.presets.iter().enumerate().map(|(i, (label, date))| {
                Row::new(vec![Cell::from(relative_number(i, dialog.selected)), Cell::from(*label), Cell::from(date.format(&date_format).to_string())])
                    .style(if dialog.selected == i { theme.selected() } else { theme.text() })
            }).chain(std::iter::once(Row::new(vec![Cell::from(relative_number(3, dialog.selected)), Cell::from("Pick Date & Time"), Cell::from("")])
                .style(if dialog.selected == 3 { theme.selected() } else { theme.text() })));
            frame.render_widget(Table::new(rows, [Constraint::Length(2), Constraint::Min(1), Constraint::Length(time_width)]).column_spacing(1), chunks[0]);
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
            let field_label = |value: String| {
                if inner.width >= 17 { format!("‹ {:^13} ›", value) }
                else { value }
            };
            let fields = [
                Line::styled(field_label(date.format("%b-%d-%Y").to_string()), if !dialog.time_field { theme.selected() } else { theme.text() }),
                Line::styled(field_label(dialog.custom_time.format(format).to_string()), if dialog.time_field { theme.selected() } else { theme.text() }),
            ];
            let content = chunks[0];
            let side_by_side = content.width >= 39 && content.height >= 8;
            let field_area = if side_by_side {
                let panels = Layout::horizontal([Constraint::Length(22), Constraint::Min(1)]).split(content);
                frame.render_widget(Paragraph::new(weeks), panels[0]);
                if panels[1].width >= CLOCK_WIDTH && panels[1].height >= CLOCK_HEIGHT + 3 {
                    let clock = Rect::new(
                        panels[1].x + (panels[1].width - CLOCK_WIDTH) / 2,
                        panels[1].y + 3,
                        CLOCK_WIDTH,
                        CLOCK_HEIGHT,
                    );
                    draw_schedule_clock(frame, theme, clock, dialog.custom_time.time());
                }
                Rect::new(panels[1].x, panels[1].y, panels[1].width, 2)
            } else if content.width >= 20 && content.height >= 10 {
                let panels = Layout::vertical([Constraint::Length(8), Constraint::Length(2)]).split(content);
                frame.render_widget(Paragraph::new(weeks).alignment(Alignment::Center), panels[0]);
                panels[1]
            } else {
                // Small terminals prioritize the editable values over an
                // incomplete calendar or a decorative clock.
                content
            };
            frame.render_widget(Paragraph::new(fields.to_vec()).alignment(Alignment::Center), field_area);
            (" Schedule (Enter) ", " Edit (Esc) ")
        }
        ScheduleStage::Confirm => {
            let zone = std::env::var("TZ").ok().filter(|value| !value.is_empty())
                .or_else(|| iana_time_zone::get_timezone().ok()).unwrap_or_else(|| "Local time".to_owned()).replace('_', " ");
            let delay = dialog.custom_time.and_local_timezone(chrono::Local).single()
                .map_or(u64::MAX, |due| (due - chrono::Local::now()).num_seconds().max(0) as u64);
            let server = app.account().and_then(|a| a.capabilities).is_some_and(|c| c.max_delayed_send > 0 && delay < c.max_delayed_send);
            frame.render_widget(Paragraph::new(vec![
                Line::styled(dialog.custom_time.format("%A, %B %d, %Y").to_string(), theme.accent()),
                Line::styled(dialog.custom_time.format(format).to_string(), theme.text()),
                Line::styled(zone, theme.muted()),
                Line::styled(if server { "Server delivery supported" } else if app.background_quit_allowed { "Device required to be online" } else { "Keep jerc running" }, theme.text()),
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
        let help_title = if app.keymap_capture {
            " Press new key · Esc cancels "
        } else {
            match dialog.stage {
                ScheduleStage::Presets => " Schedule Send keybindings ",
                ScheduleStage::Custom => " Pick Date & Time keybindings ",
                ScheduleStage::Confirm => " Confirm Scheduled Send keybindings ",
            }
        };
        draw_help_palette_with_keys(frame, theme, help_title,
            entries, &dialog.help_query, &matches,
            (dialog.help_selected, dialog.help_scroll, Some((&app.keymap, dialog.stage.keymap_context()))));
    }
}

// Braille cells contain a 2×4 dot grid. Give the exact integer pivot an
// interior dot row: with an odd cell height it lies on the second dot row,
// avoiding the isolated seventh/eighth-dot glyphs on horizontal hands.
const CLOCK_WIDTH: u16 = 15;
const CLOCK_HEIGHT: u16 = 7;
const CLOCK_CENTER_X: i32 = (CLOCK_WIDTH as i32 * 2 - 1) / 2;
const CLOCK_CENTER_Y: i32 = (CLOCK_HEIGHT as i32 * 4 - 1) / 2;
const CLOCK_RADIUS: i32 = 13;
const CLOCK_HOUR_LENGTH: i32 = 6;
const CLOCK_MINUTE_LENGTH: i32 = 8;
const BRAILLE_DOTS: [[u8; 2]; 4] = [[1, 8], [2, 16], [4, 32], [64, 128]];
type ClockPixels = [[u8; CLOCK_WIDTH as usize]; CLOCK_HEIGHT as usize];

/// Draw one dot in coordinates relative to the exact center of the face.
fn clock_dot(pixels: &mut ClockPixels, x: i32, y: i32) {
    let x = (CLOCK_CENTER_X + x) as usize;
    let y = (CLOCK_CENTER_Y + y) as usize;
    pixels[y / 4][x / 2] |= BRAILLE_DOTS[y % 4][x % 2];
}

/// Plot all eight reflections at once, ensuring pixel-perfect face symmetry.
fn clock_octants(pixels: &mut ClockPixels, x: i32, y: i32) {
    for (x, y) in [(x, y), (y, x)] {
        for sx in [-1, 1] {
            for sy in [-1, 1] {
                clock_dot(pixels, x * sx, y * sy);
            }
        }
    }
}

fn clock_face() -> ClockPixels {
    let mut face = [[0; CLOCK_WIDTH as usize]; CLOCK_HEIGHT as usize];
    // Midpoint circle: every dot has its exact reflected counterparts.
    let mut x = CLOCK_RADIUS;
    let mut y = 0;
    let mut error = 1 - x;
    while x >= y {
        clock_octants(&mut face, x, y);
        y += 1;
        if error < 0 {
            error += 2 * y + 1;
        } else {
            x -= 1;
            error += 2 * (y - x) + 1;
        }
    }
    // Twelve two-dot radial ticks. Keep their cells separate from either
    // moving hand; a Braille cell can only have one foreground color.
    for (x, y) in [(11, 0), (12, 0), (10, 6), (11, 6)] {
        clock_octants(&mut face, x, y);
    }
    face
}

/// Rasterize a one-dot-wide hand from the pivot to a single rounded endpoint.
fn clock_hand(pixels: &mut ClockPixels, angle: f64, length: i32) {
    let end_x = (angle.sin() * f64::from(length)).round() as i32;
    let end_y = (-angle.cos() * f64::from(length)).round() as i32;
    let dx = end_x.abs();
    let dy = -end_y.abs();
    let sx = end_x.signum();
    let sy = end_y.signum();
    let (mut x, mut y) = (0, 0);
    let mut error = dx + dy;
    loop {
        clock_dot(pixels, x, y);
        if (x, y) == (end_x, end_y) {
            break;
        }
        let twice = 2 * error;
        if twice >= dy {
            error += dy;
            x += sx;
        }
        if twice <= dx {
            error += dx;
            y += sy;
        }
    }
}

fn clock_pixels(time: NaiveTime) -> (ClockPixels, ClockPixels, ClockPixels) {
    use std::f64::consts::TAU;
    let face = clock_face();
    let mut hour_hand = [[0; CLOCK_WIDTH as usize]; CLOCK_HEIGHT as usize];
    let mut minute_hand = [[0; CLOCK_WIDTH as usize]; CLOCK_HEIGHT as usize];
    let minute = f64::from(time.minute());
    let hour = f64::from(time.hour() % 12) + minute / 60.0;
    clock_hand(&mut hour_hand, hour * TAU / 12.0, CLOCK_HOUR_LENGTH);
    clock_hand(&mut minute_hand, minute * TAU / 60.0, CLOCK_MINUTE_LENGTH);
    (face, hour_hand, minute_hand)
}

fn draw_schedule_clock(frame: &mut Frame<'_>, theme: &Theme, area: Rect, time: NaiveTime) {
    let (face, hours, minutes) = clock_pixels(time);
    for (y, face_row) in face.iter().enumerate() {
        for (x, &face) in face_row.iter().enumerate() {
            let hour = hours[y][x];
            let minute = minutes[y][x];
            // Each Braille cell has one foreground color. Preserve both hands
            // in shared cells using the minute hand's color (including the
            // pivot). Face dots never inherit either hand's color.
            let (bits, color) = if minute != 0 {
                (hour | minute, theme.accent)
            } else if hour != 0 {
                (hour, theme.visual)
            } else {
                (face, theme.muted)
            };
            if bits != 0 {
                let glyph = char::from_u32(0x2800 + u32::from(bits)).expect("braille glyph");
                let style = Style::default().fg(color);
                frame.buffer_mut()[(area.x + x as u16, area.y + y as u16)]
                    .set_symbol(&glyph.to_string())
                    .set_style(style);
            }
        }
    }
}

pub(super) fn draw_scheduled_email(frame: &mut Frame<'_>, app: &mut App) {
    let theme = app.theme().clone();
    let mode = app.visual_selection_style;
    let area = centered_rect(Rect::new(frame.area().x, frame.area().y, frame.area().width, frame.area().height.saturating_sub(1)), 100, 70);
    let inner = popup_inner(frame, &theme, area, " Scheduled Email ", theme.accent());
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
                Line::styled(if app.scheduled_view.as_ref().and_then(|view| view.rows.get(view.selected)).is_some_and(|row| row.remote) {
                    if app.scheduled_view.as_ref().and_then(|view| view.rows.get(view.selected)).is_some_and(|row| row.verified) {
                        "Delivery: server"
                    } else { "Delivery: server (time unverified)" }
                } else { "Delivery: local outbox" }, theme.muted()),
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
            frame.render_widget(Paragraph::new("This mail is no longer scheduled."), chunks[0]);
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
            Row::new(vec![Cell::from(format!(" {number:>number_width$}")), Cell::from(if row.remote && !row.verified { "?" } else if row.remote { "☁︎" } else { " " }),
                Cell::from(row.sender.as_str()), Cell::from(row.subject.as_str()), Cell::from(row.date.as_str())])
                .style(browser_row_style(&theme, mode, false, false, index == view.selected, false))
        });
        let mut columns = mail_columns(view.rows.len(), chunks[0].width);
        columns[4] = Constraint::Length(if chunks[0].width >= 54 { 17 } else { 9 });
        frame.render_widget(Table::new(rows, columns).column_spacing(1), chunks[0]);
    }
    let shortcut = |description| app.keymap.display_key("scheduled", crate::app::SCHEDULED_HELP.iter()
        .find(|entry| entry.description == description).expect("scheduled shortcut"));
    let cancel_key = shortcut("cancel selected scheduled email");
    let up = shortcut("move up (arrow)");
    let down = shortcut("move down (arrow)");
    let movement = if up == "Up" && down == "Down" { "↑↓".to_owned() } else { format!("{up}/{down}") };
    let guidance = if view.confirm { vec![("Enter", "discard"), ("Esc", "keep")] }
        else if detail { vec![(movement.as_str(), "scroll"), ("?", "help"), ("Esc", "back")] }
        else { vec![(movement.as_str(), "select"), ("Enter", "view"), (cancel_key.as_str(), "cancel"), ("?", "help"), ("Esc", "close")] };
    frame.render_widget(Paragraph::new(shortcut_footer(&theme, chunks[1].width, &guidance)), chunks[1]);
    if view.confirm {
        draw_short_confirmation(frame, &theme, 48, " Cancel Scheduled Email ",
            if view.rows.get(view.selected).is_some_and(|row| row.remote) { "Cancel server delivery?
A filed copy may remain." } else { "Cancel and discard this unsent mail?" }, Style::default().fg(theme.warning), true);
    }
    if view.help {
        let entries = crate::app::SCHEDULED_HELP;
        let matches = ranked_help_matches(entries, &view.help_query);
        draw_help_palette_with_keys(frame, &theme,
            if app.keymap_capture { " Press new key · Esc cancels " } else { " Scheduled Email keybindings " },
            entries, &view.help_query, &matches,
            (view.help_selected, view.help_scroll, Some((&app.keymap, "scheduled"))));
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    fn dot_is_set(pixels: &ClockPixels, x: i32, y: i32) -> bool {
        let x = (CLOCK_CENTER_X + x) as usize;
        let y = (CLOCK_CENTER_Y + y) as usize;
        pixels[y / 4][x / 2] & BRAILLE_DOTS[y % 4][x % 2] != 0
    }

    #[test]
    fn clock_face_is_symmetric_across_both_axes_and_diagonals() {
        let face = clock_face();
        for y in -CLOCK_RADIUS..=CLOCK_RADIUS {
            for x in -CLOCK_RADIUS..=CLOCK_RADIUS {
                let dot = dot_is_set(&face, x, y);
                assert_eq!(dot, dot_is_set(&face, -x, y), "x={x}, y={y}");
                assert_eq!(dot, dot_is_set(&face, x, -y), "x={x}, y={y}");
                assert_eq!(dot, dot_is_set(&face, y, x), "x={x}, y={y}");
            }
        }
        assert!(!dot_is_set(&face, 0, 0));
        for (x, y) in [
            (0, -CLOCK_RADIUS),
            (CLOCK_RADIUS, 0),
            (0, CLOCK_RADIUS),
            (-CLOCK_RADIUS, 0),
        ] {
            assert!(dot_is_set(&face, x, y));
        }
    }

    #[test]
    fn clock_hands_share_the_exact_center_and_have_distinct_lengths() {
        let (_, hours, minutes) = clock_pixels(NaiveTime::from_hms_opt(3, 0, 0).unwrap());
        for x in 0..=CLOCK_HOUR_LENGTH {
            assert!(dot_is_set(&hours, x, 0));
        }
        for y in -CLOCK_MINUTE_LENGTH..=0 {
            assert!(dot_is_set(&minutes, 0, y));
        }
        assert!(!dot_is_set(&hours, CLOCK_HOUR_LENGTH + 1, 0));
        assert!(!dot_is_set(&minutes, 0, -CLOCK_MINUTE_LENGTH - 1));
        for hour in 0..12 {
            for minute in 0..60 {
                let (_, hours, minutes) = clock_pixels(NaiveTime::from_hms_opt(hour, minute, 0).unwrap());
                assert!(dot_is_set(&hours, 0, 0), "{hour}:{minute}");
                assert!(dot_is_set(&minutes, 0, 0), "{hour}:{minute}");
            }
        }
    }

    #[test]
    fn clock_hands_never_share_a_braille_cell_with_the_face() {
        for hour in 0..12 {
            for minute in 0..60 {
                let time = NaiveTime::from_hms_opt(hour, minute, 0).unwrap();
                let (face, hours, minutes) = clock_pixels(time);
                for (row, face_row) in face.iter().enumerate() {
                    for (col, &face) in face_row.iter().enumerate() {
                        assert!(
                            face == 0 || (hours[row][col] | minutes[row][col]) == 0,
                            "{time}: mixed face and hand dots in cell ({col}, {row})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn clock_uses_theme_colors_and_preserves_both_hands_in_shared_cells() {
        use ratatui::{Terminal, backend::TestBackend};

        let theme = crate::theme::load_themes()
            .into_iter()
            .find(|theme| theme.id == "tokyo-night")
            .unwrap();
        let time = NaiveTime::from_hms_opt(3, 0, 0).unwrap();
        let (face, hours, minutes) = clock_pixels(time);
        let mut terminal = Terminal::new(TestBackend::new(CLOCK_WIDTH, CLOCK_HEIGHT)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                draw_schedule_clock(frame, &theme, area, time);
                let buffer = frame.buffer_mut();
                for (y, face_row) in face.iter().enumerate() {
                    for (x, &face) in face_row.iter().enumerate() {
                        let hour = hours[y][x];
                        let minute = minutes[y][x];
                        let bits = face | hour | minute;
                        if bits == 0 {
                            continue;
                        }
                        let cell = &buffer[(x as u16, y as u16)];
                        let expected = char::from_u32(0x2800 + u32::from(bits)).unwrap();
                        let mut glyph = cell.symbol().chars();
                        assert_eq!(glyph.next(), Some(expected));
                        assert_eq!(glyph.next(), None);
                        let color = if minute != 0 {
                            theme.accent
                        } else if hour != 0 {
                            theme.visual
                        } else {
                            theme.muted
                        };
                        assert_eq!(cell.fg, color);
                    }
                }
            })
            .unwrap();
    }

    #[test]
    fn cardinal_hands_are_single_pixel_straight_lines() {
        use std::f64::consts::TAU;
        for length in [CLOCK_HOUR_LENGTH, CLOCK_MINUTE_LENGTH] {
            for (quarter, (dx, dy)) in [(0, -1), (1, 0), (0, 1), (-1, 0)]
                .into_iter()
                .enumerate()
            {
                let mut hand = [[0; CLOCK_WIDTH as usize]; CLOCK_HEIGHT as usize];
                clock_hand(&mut hand, quarter as f64 * TAU / 4.0, length);
                for y in -CLOCK_RADIUS..=CLOCK_RADIUS {
                    for x in -CLOCK_RADIUS..=CLOCK_RADIUS {
                        let expected = (0..=length).any(|step| (x, y) == (dx * step, dy * step));
                        assert_eq!(
                            dot_is_set(&hand, x, y),
                            expected,
                            "quarter={quarter}, x={x}, y={y}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn clock_face_is_fixed_and_hands_follow_both_hour_and_minute() {
        let at = |hour, minute| NaiveTime::from_hms_opt(hour, minute, 0).unwrap();
        let (face, hours, minutes) = clock_pixels(at(3, 0));
        assert_eq!(face, clock_pixels(at(4, 15)).0);
        assert_ne!(hours, clock_pixels(at(4, 0)).1);
        assert_ne!(minutes, clock_pixels(at(3, 15)).2);
        assert_eq!((face, hours, minutes), clock_pixels(at(15, 0)));
    }
}
