//! Reader rendering.

use super::*;

/// In compact mode only the sender email address is hidden when a display
/// name is available. Mail with no sender display name must remain identifiable.
pub(super) fn sender_header_value(
    from_name: &str,
    from_address: &str,
    show_details: bool,
) -> String {
    if from_name.is_empty() {
        from_address.to_owned()
    } else if from_address.is_empty() || !show_details {
        from_name.to_owned()
    } else {
        format!("{from_name} <{from_address}>")
    }
}

/// Preserve all To/Cc/Bcc header rows in compact mode while hiding each
/// mailbox's address when it has a readable display name. Bare addresses
/// remain visible instead of turning a header into an empty label. Commas
/// inside quoted names or angle addresses are not recipient separators.
pub(super) fn compact_recipient_header(value: &str) -> String {
    let mut recipients = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    let mut angle_depth = 0usize;
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quoted {
            escaped = true;
            continue;
        }
        if ch == '"' {
            quoted = !quoted;
            continue;
        }
        if quoted {
            continue;
        }
        match ch {
            '<' => angle_depth += 1,
            '>' => angle_depth = angle_depth.saturating_sub(1),
            ',' if angle_depth == 0 => {
                recipients.push(compact_recipient(value[start..index].trim()));
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    recipients.push(compact_recipient(value[start..].trim()));
    recipients.join(", ")
}

pub(super) fn compact_recipient(value: &str) -> String {
    let Some(start) = value.rfind('<') else {
        return value.to_owned();
    };
    let Some(end) = value[start..].find('>').map(|end| start + end) else {
        return value.to_owned();
    };
    if !value[start + 1..end].contains('@') {
        return value.to_owned();
    }
    // Only discard the address when we have an actual name to show. Leave
    // e.g. <someone@example.com> and malformed input untouched.
    let name = value[..start].trim();
    if name.is_empty() {
        return value.to_owned();
    }
    let unquoted = name
        .strip_prefix('"')
        .and_then(|name| name.strip_suffix('"'));
    let name = unquoted.unwrap_or(name);
    let trailing = value[end + 1..].trim();
    format!("{name}{trailing}")
}

/// Shared mail/notice header treatment: accent label followed by ordinary text.
/// Passing the style lets Notices use amber labels without changing mail colors.
pub(super) fn reader_labeled_line(
    label: &'static str,
    value: impl Into<String>,
    label_style: Style,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(label, label_style),
        Span::raw(value.into()),
    ])
}

pub(super) fn reader_divider(theme: &Theme, width: u16) -> Line<'static> {
    Line::styled("─".repeat(usize::from(width)), theme.border())
}

/// Only addresses and Message-ID collapse with `m`. From, To, Cc and Bcc
/// stay visible, as do all display names, subjects and dates.
pub(super) fn reader_header_lines(
    message: &crate::model::MessageSummary,
    show_details: bool,
    theme: &Theme,
    flag: Option<Span<'static>>,
) -> Vec<Line<'static>> {
    let mut subject = reader_labeled_line("Subject: ", message.subject.clone(), theme.accent());
    if let Some(flag) = flag {
        subject.spans.insert(1, flag);
        subject.spans.insert(2, Span::raw(" "));
    }
    let from = sender_header_value(&message.from_name, &message.from_address, show_details);
    let mut lines = vec![
        reader_labeled_line("From: ", from, theme.accent()),
        reader_labeled_line(
            "Date: ",
            if message.timestamp > 0 {
                chrono::DateTime::<chrono::Utc>::from_timestamp(message.timestamp, 0)
                    .map(|date| {
                        date.with_timezone(&chrono::Local)
                            .format("%a, %b %-d, %Y at %-I:%M %p %Z")
                            .to_string()
                    })
                    .unwrap_or_else(|| "unknown".to_owned())
            } else {
                "unknown".to_owned()
            },
            theme.accent(),
        ),
        reader_labeled_line(
            "To: ",
            if message.to.is_empty() {
                "(not supplied)".to_owned()
            } else if show_details {
                message.to.clone()
            } else {
                compact_recipient_header(&message.to)
            },
            theme.accent(),
        ),
        subject,
    ];
    if !message.cc.is_empty() {
        lines.push(reader_labeled_line(
            "Cc: ",
            if show_details {
                message.cc.clone()
            } else {
                compact_recipient_header(&message.cc)
            },
            theme.accent(),
        ));
    }
    if !message.bcc.is_empty() {
        lines.push(reader_labeled_line(
            "Bcc: ",
            if show_details {
                message.bcc.clone()
            } else {
                compact_recipient_header(&message.bcc)
            },
            theme.accent(),
        ));
    }
    if show_details && let Some(message_id) = &message.message_id {
        lines.push(reader_labeled_line(
            "Message-ID: ",
            format!("<{message_id}>"),
            theme.accent(),
        ));
    }
    lines
}

pub(super) fn preview_split_border_style(theme: &Theme, resizing: bool) -> Style {
    if resizing {
        theme.accent()
    } else {
        theme.border()
    }
}

pub(super) fn draw_message(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let theme = app.theme().clone();
    let content_area = if !app.message_open {
        let block = Block::default()
            .borders(Borders::LEFT)
            .border_style(preview_split_border_style(&theme, app.preview_resizing));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    } else {
        area
    };

    if app
        .account()
        .and_then(|account| account.selected_message())
        .is_none()
    {
        frame.render_widget(
            Paragraph::new("No message selected").style(theme.muted()),
            content_area,
        );
        app.set_reader_layout(0, usize::from(content_area.height.max(1)), 0, None);
        return;
    }

    // html2text performs real table/centering decisions while it renders. Reflow
    // the original HTML to the actual reader width rather than freezing every
    // message at the worker's fallback width and wrapping that output later.
    let reader_active = app.message_open;
    let gutter_width = if reader_active { 5usize } else { 0 };
    let body_width = usize::from(content_area.width)
        .saturating_sub(gutter_width)
        .max(20);
    app.ensure_reader_html_layout(body_width);
    // An obscured image cannot be composited like text: a graphics escape
    // sequence is indivisible. In particular, Kitty marks its first upload
    // as consumed during widget rendering, even if a later popup clears it.
    // Keep the cached protocol/layout, but do not draw underneath a modal.
    let graphics_visible = !app.has_visible_toasts()
        && !app.attachment_picker_visible
        && !app.help_visible
        && !app.theme_picker_visible
        && !app.show_startup_warnings
        && !app.manual_review_visible
        && app.composer.is_none()
        && app.setup.is_none()
        && app.contacts_modal.is_none()
        && app.confirmation.is_none()
        && app.remove_account_confirmation.is_none()
        && app.detach_confirmation.is_none()
        && app.patch_dialog.is_none()
        && app.flag_picker.is_none()
        && !app.draft_resume_prompt_open()
        && app.text_mouse_menu_view(frame.area()).is_none();
    if graphics_visible {
        app.ensure_reader_image(
            content_area
                .width
                .saturating_sub(u16::try_from(gutter_width).unwrap_or(0)),
            // Leave the header/divider visible but otherwise let images use the real
            // reader viewport. The old fixed 12-row cap made banners/photos much
            // smaller than the same message in a browser.
            content_area.height.saturating_sub(6).max(1),
        );
    }
    let reader_image_size = app.reader_image_protocol().map(|image| image.size());

    let reader_cursor = app.reader_navigation.row;
    let reader_column = app.reader_navigation.column;
    let reader_visual = app.reader_visual_range();
    let reader_illuminate = (reader_active && reader_visual.is_none())
        .then(|| {
            let account = app.account()?;
            let body = account.selected_body()?;
            let showing_html = body.has_html_alternative() && account.prefer_html;
            reader_word_at(
                body.display_text(showing_html),
                reader_cursor,
                reader_column,
            )
        })
        .flatten();

    let quoted_diff_highlighting = app.quoted_diff_highlighting;
    let (lines, body_start, body_line_count, image_start) = {
        let account = app.account().expect("account exists");
        let message = account.selected_message().expect("message checked above");

        let flag = flag_icon_span(
            account.display_flag_colors(message),
            app.flag_icon_style,
            app.flag_palette,
            &theme,
        );
        let mut lines = reader_header_lines(message, app.show_header_details, &theme, flag);
        if let Some(body) = account.selected_body() {
            if body.attachment_count > 0 {
                let preview = body
                    .attachment_names
                    .iter()
                    .take(2)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                let overflow = body.attachment_names.len().saturating_sub(2);
                let label = if preview.is_empty() {
                    format!("{} attachment(s)", body.attachment_count)
                } else if overflow > 0 {
                    format!("{preview}  +{overflow} more")
                } else {
                    preview
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        "⧉  ",
                        Style::default()
                            .fg(theme.warning)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(label, theme.text()),
                    Span::styled("   Ctrl-a: view", theme.muted()),
                ]));
            }
        } else if message.has_attachment_hint {
            let names = crate::mail::visible_attachment_hints(&message.attachment_names_hint)
                .into_iter()
                .take(2)
                .collect::<Vec<_>>()
                .join("  ·  ");
            lines.push(Line::from(vec![
                Span::styled(
                    "⧉  ",
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if names.is_empty() {
                        "Attachments (Ctrl-a: browse)".to_owned()
                    } else {
                        names
                    },
                    theme.text(),
                ),
            ]));
        }
        lines.push(reader_divider(&theme, content_area.width));
        lines.push(Line::raw(""));

        let image_start = reader_image_size.map(|_| lines.len());
        if let Some(size) = reader_image_size {
            lines.extend((0..usize::from(size.height.saturating_add(1))).map(|_| Line::raw("")));
        }
        let body_start = lines.len();
        let mut body_line_count = 0usize;

        if let Some(body) = account.selected_body() {
            let showing_html = body.has_html_alternative() && account.prefer_html;
            if showing_html {
                if let Some(html_lines) = &body.html_lines {
                    body_line_count = html_lines.len();
                    let rendered = html_lines
                        .iter()
                        .map(|line| {
                            line.spans
                                .iter()
                                .map(|span| span.text.as_str())
                                .collect::<String>()
                        })
                        .collect::<Vec<_>>();
                    let texts = rendered.iter().map(String::as_str).collect::<Vec<_>>();
                    let diff_lines = if quoted_diff_highlighting {
                        classify_patch_lines_with_quotes(&texts, true)
                    } else {
                        classify_patch_lines(&texts)
                    };
                    lines.extend(html_lines.iter().enumerate().map(|(line_index, line)| {
                        rich_html_line(
                            line,
                            line_index,
                            body_line_count,
                            body_width,
                            ReaderView {
                                cursor: reader_cursor,
                                column: reader_column,
                                visual: reader_visual,
                                active: reader_active,
                                quoted_diff_highlighting,
                                theme: &theme,
                            },
                            diff_lines[line_index],
                            reader_illuminate.as_deref(),
                        )
                    }));
                } else {
                    let rendered = body.display_text(true).lines().collect::<Vec<_>>();
                    body_line_count = rendered.len();
                    let diff_lines = if quoted_diff_highlighting {
                        classify_patch_lines_with_quotes(&rendered, true)
                    } else {
                        classify_patch_lines(&rendered)
                    };
                    lines.extend(rendered.into_iter().enumerate().map(|(line_index, line)| {
                        plain_reader_line(
                            line,
                            line_index,
                            body_line_count,
                            body_width,
                            ReaderView {
                                cursor: reader_cursor,
                                column: reader_column,
                                visual: reader_visual,
                                active: reader_active,
                                quoted_diff_highlighting,
                                theme: &theme,
                            },
                            diff_lines[line_index],
                            reader_illuminate.as_deref(),
                        )
                    }));
                }
            } else {
                let rendered = body.display_text(false).lines().collect::<Vec<_>>();
                body_line_count = rendered.len();
                let diff_lines = if quoted_diff_highlighting {
                    classify_patch_lines_with_quotes(&rendered, true)
                } else {
                    classify_patch_lines(&rendered)
                };
                lines.extend(rendered.into_iter().enumerate().map(|(line_index, line)| {
                    plain_reader_line(
                        line,
                        line_index,
                        body_line_count,
                        body_width,
                        ReaderView {
                            cursor: reader_cursor,
                            column: reader_column,
                            visual: reader_visual,
                            active: reader_active,
                            quoted_diff_highlighting,
                            theme: &theme,
                        },
                        diff_lines[line_index],
                        reader_illuminate.as_deref(),
                    )
                }));
            }
        } else if account.is_loading_body() {
            lines.push(Line::styled("Loading message…", theme.muted()));
        } else if account.cached_mailbox_unverified() {
            lines.push(Line::styled(
                "Body not cached · reconnect to fetch this message",
                theme.muted(),
            ));
        } else {
            lines.push(Line::styled("Message body not loaded", theme.muted()));
        }

        (lines, body_start, body_line_count, image_start)
    };

    let image_visual_start = image_start.map(|start| {
        Paragraph::new(Text::from(lines[..start].to_vec()))
            .wrap(Wrap { trim: false })
            .line_count(content_area.width.max(1))
    });
    // Cursor motions address logical message lines, but Paragraph wraps those
    // lines into *terminal rows*. Using body_start + reader_cursor for the
    // scroll position loses all preceding wraps and eventually leaves the
    // cursor below the viewport. Measure the row with Paragraph's own layout.
    let visual_cursor_row =
        if reader_active && body_line_count > 0 && app.reader_needs_scroll_follow() {
            reader_visual_cursor_row(
                &lines,
                body_start,
                reader_cursor.min(body_line_count - 1),
                content_area.width,
            )
        } else {
            None
        };
    let diff_rows = diff_background_rows(&lines, content_area.width, true);
    // Preserve the exact wrapped row layout for the mouse. A plain short
    // logical line occupies one row; only long lines require the wrapper.
    let visual_lines = lines
        .iter()
        .map(|line| reader_mouse_line_height(line, content_area.width))
        .sum::<usize>();
    let viewport_height = usize::from(content_area.height.max(1));
    let max_scroll =
        u16::try_from(visual_lines.saturating_sub(viewport_height)).unwrap_or(u16::MAX);
    app.set_reader_layout(
        body_line_count,
        viewport_height,
        max_scroll,
        visual_cursor_row,
    );
    let scroll = app.account().map_or(0, |account| account.preview_scroll);
    if reader_active {
        refresh_reader_mouse_links(app, &lines, body_start, content_area, scroll);
    }
    let paragraph = Paragraph::new(Text::from(lines))
        .style(theme.text())
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph.scroll((scroll, 0)), content_area);
    paint_diff_background_rows(frame, content_area, usize::from(scroll), &diff_rows);

    if graphics_visible
        && let (Some(protocol), Some(start)) = (app.reader_image_protocol(), image_visual_start)
        && start >= usize::from(scroll)
    {
        let size = protocol.size();
        let gutter = u16::try_from(gutter_width).unwrap_or(0);
        let available = content_area.width.saturating_sub(gutter);
        let x = content_area
            .x
            .saturating_add(gutter)
            .saturating_add(available.saturating_sub(size.width) / 2);
        let visible_start = start.saturating_sub(usize::from(scroll));
        let y = content_area
            .y
            .saturating_add(u16::try_from(visible_start).unwrap_or(u16::MAX));
        if size.width.min(available) > 0
            && size.height > 0
            && y.saturating_add(size.height) <= content_area.bottom()
        {
            frame.render_widget(
                TerminalImage::new(protocol),
                Rect::new(x, y, size.width.min(available), size.height),
            );
        }
    }
}

fn reader_mouse_line_height(line: &Line<'_>, width: u16) -> usize {
    if line.width() <= usize::from(width.max(1)) {
        1
    } else {
        Paragraph::new(line.clone())
            .wrap(Wrap { trim: false })
            .line_count(width.max(1))
            .max(1)
    }
}

fn mouse_link_scheme(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:")
}

/// Cache only the displayed cell mapping, not the body. The fingerprint
/// includes span boundaries because wrapping can depend on grapheme layout.
/// Relative gutter digits have fixed ASCII width and never affect hit positions.
fn refresh_reader_mouse_links(
    app: &mut App,
    lines: &[Line<'_>],
    body_start: usize,
    area: Rect,
    scroll: u16,
) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let Some(account) = app.account() else {
        return;
    };
    let Some(message) = account.selected_message() else {
        return;
    };
    let Some(body) = account.selected_body() else {
        return;
    };
    if area.width == 0 || area.height == 0 {
        return;
    }
    let html = body.has_html_alternative() && account.prefer_html;
    let mut hash = DefaultHasher::new();
    body_start.hash(&mut hash);
    lines.len().hash(&mut hash);
    for (i, line) in lines.iter().enumerate() {
        line.spans.len().hash(&mut hash);
        for (j, span) in line.spans.iter().enumerate() {
            if i >= body_start && j == 0 {
                span.content.len().hash(&mut hash);
            } else {
                span.content.hash(&mut hash);
            }
        }
    }
    body.display_text(html).hash(&mut hash);
    if html && let Some(rich) = &body.html_lines {
        for line in rich.iter() {
            line.spans.len().hash(&mut hash);
            for span in &line.spans {
                span.text.len().hash(&mut hash);
                span.style.link.hash(&mut hash);
            }
        }
    }
    let fingerprint = hash.finish();
    let context = (app.account_index, message.id.clone(), html, scroll, area);
    if app.reader_mouse_links.context.as_ref() != Some(&context)
        || app.reader_mouse_links.layout_fingerprint != fingerprint
    {
        app.reader_mouse_links = reader_mouse_links(app, lines, body_start, area, scroll);
        app.reader_mouse_links.layout_fingerprint = fingerprint;
    }
    app.reader_mouse_links.active = true;
}

fn reader_mouse_links(
    app: &App,
    lines: &[Line<'_>],
    body_start: usize,
    area: Rect,
    scroll: u16,
) -> crate::ui::ReaderMouseLinks {
    use ratatui::{buffer::Buffer, widgets::Widget};
    let mut result = crate::ui::ReaderMouseLinks::default();
    let Some(account) = app.account() else {
        return result;
    };
    let Some(message) = account.selected_message() else {
        return result;
    };
    let Some(body) = account.selected_body() else {
        return result;
    };
    if area.width == 0 || area.height == 0 {
        return result;
    }
    let html = body.has_html_alternative() && account.prefer_html;
    result.context = Some((app.account_index, message.id.clone(), html, scroll, area));
    let rich = if html { body.html_lines.as_ref() } else { None };
    let text = body.display_text(html);
    let mut source_lines = text.lines();
    let mut visual_row = 0usize;
    let scroll = usize::from(scroll);
    let end = scroll.saturating_add(usize::from(area.height));
    for (i, line) in lines.iter().enumerate() {
        if visual_row >= end {
            break;
        }
        let height = reader_mouse_line_height(line, area.width);
        let next = visual_row.saturating_add(height);
        let source = if i >= body_start {
            source_lines.next()
        } else {
            None
        };
        if i >= body_start && next > scroll {
            let logical = i - body_start;
            if let Some(source) = source {
                reader_text_mouse_hits(
                    &mut result.text_hits,
                    line,
                    source,
                    logical,
                    area,
                    visual_row,
                    next,
                    scroll,
                );
            }
            let mut ranges = Vec::<(usize, usize)>::new();
            if let Some(rich_line) = rich.and_then(|rich| rich.get(logical)) {
                let mut start = 0;
                for span in &rich_line.spans {
                    let end = start + span.text.chars().count();
                    if end > start && span.style.link.as_deref().is_some_and(mouse_link_scheme) {
                        ranges.push((start, end));
                    }
                    start = end;
                }
            }
            // The existing reader also recognizes literal HTTP(S) URLs.
            if let Some(source) = source
                && (source.contains("http://") || source.contains("https://"))
            {
                let mut start = 0;
                for token in source.split_inclusive(char::is_whitespace) {
                    let len = token.chars().count();
                    let trimmed = token.trim_end();
                    let token_end = start + trimmed.chars().count();
                    if token_end > start
                        && trimmed.len() <= 8192
                        && (trimmed.contains("http://") || trimmed.contains("https://"))
                        && crate::app::url_at_cursor(trimmed, 0).is_some()
                        && !ranges.iter().any(|&(a, b)| a < token_end && b > start)
                    {
                        ranges.push((start, token_end));
                    }
                    start += len;
                }
            }
            if !ranges.is_empty() {
                // Use the exact displayed text (including the number gutter
                // and padding) with temporary link-ID colors, then let the
                // same Paragraph wrapper place those IDs on screen. The
                // scratch buffer is limited to the visible part of one line.
                ranges.sort_unstable();
                ranges.truncate(256);
                let gutter = line
                    .spans
                    .first()
                    .map_or(0, |span| span.content.chars().count());
                let mut spans = Vec::new();
                let mut offset = 0usize;
                let mut range_index = 0usize;
                for span in &line.spans {
                    let text = span.content.as_ref();
                    let count = text.chars().count();
                    let end = offset + count;
                    let mut local_chars = 0usize;
                    let mut local_byte = 0usize;
                    while local_chars < count {
                        let global = offset + local_chars;
                        while range_index < ranges.len() && gutter + ranges[range_index].1 <= global
                        {
                            range_index += 1;
                        }
                        let (stop, style) = if let Some(&(start, finish)) = ranges.get(range_index)
                        {
                            if global < gutter + start {
                                (end.min(gutter + start), Style::default())
                            } else {
                                let id = range_index + 1;
                                (
                                    end.min(gutter + finish),
                                    Style::default().fg(Color::Rgb(
                                        (id >> 16) as u8,
                                        (id >> 8) as u8,
                                        id as u8,
                                    )),
                                )
                            }
                        } else {
                            (end, Style::default())
                        };
                        let n = stop - global;
                        let next_byte = text[local_byte..]
                            .char_indices()
                            .nth(n)
                            .map_or(text.len(), |(i, _)| local_byte + i);
                        spans.push(Span::styled(&text[local_byte..next_byte], style));
                        local_chars += n;
                        local_byte = next_byte;
                    }
                    offset = end;
                }
                let top = visual_row.max(scroll);
                let bottom = next.min(end);
                let scratch = Rect::new(0, 0, area.width, (bottom - top) as u16);
                let mut buffer = Buffer::empty(scratch);
                let tagged = Line::from(spans);
                Paragraph::new(tagged)
                    .wrap(Wrap { trim: false })
                    .scroll(((top - visual_row).min(usize::from(u16::MAX)) as u16, 0))
                    .render(scratch, &mut buffer);
                for y in 0..scratch.height {
                    let mut x = 0;
                    while x < scratch.width {
                        let cell = &buffer[(x, y)];
                        let width = UnicodeWidthStr::width(cell.symbol())
                            .max(1)
                            .min(usize::from(scratch.width - x))
                            as u16;
                        if let Color::Rgb(r, g, b) = cell.fg {
                            let id =
                                (usize::from(r) << 16) | (usize::from(g) << 8) | usize::from(b);
                            if let Some(&(column, _)) =
                                id.checked_sub(1).and_then(|id| ranges.get(id))
                            {
                                let rect = Rect::new(
                                    area.x + x,
                                    area.y + (top - scroll) as u16 + y,
                                    width,
                                    1,
                                );
                                if let Some((previous, previous_row, previous_column)) =
                                    result.hits.last_mut()
                                    && *previous_row == logical
                                    && *previous_column == column
                                    && previous.y == rect.y
                                    && previous.right() == rect.x
                                {
                                    previous.width += width;
                                } else {
                                    result.hits.push((rect, logical, column));
                                }
                            }
                        }
                        x += width;
                    }
                }
            }
        }
        visual_row = next;
    }
    result
}

/// Map visible terminal cells to logical body character offsets. Use the same
/// Paragraph wrapper for long lines; short lines require no scratch buffer.
#[allow(clippy::too_many_arguments)]
fn reader_text_mouse_hits(
    hits: &mut Vec<(Rect, crate::app::ReaderPosition)>,
    line: &Line<'_>,
    source: &str,
    logical: usize,
    area: Rect,
    visual_row: usize,
    next: usize,
    scroll: usize,
) {
    use crate::app::ReaderPosition;
    use ratatui::{buffer::Buffer, widgets::Widget};
    let last = source.chars().count().saturating_sub(1);
    let gutter = line.spans.first().map_or(0, Span::width);
    let position = |column| ReaderPosition {
        line: logical,
        column,
    };
    let top = visual_row.max(scroll);
    let bottom = next.min(scroll.saturating_add(usize::from(area.height)));
    if top >= bottom {
        return;
    }
    // Common case: a logical row fits without wrapping. Map wide glyphs to
    // their first character and trailing cells to the end of the text.
    if next == visual_row + 1 {
        let y = area.y + (top - scroll) as u16;
        let mut x = gutter.min(usize::from(area.width));
        let mut column = 0;
        for glyph in source.graphemes(true) {
            let width =
                UnicodeWidthStr::width(glyph).min(usize::from(area.width).saturating_sub(x));
            if width > 0 {
                hits.push((
                    Rect::new(area.x + x as u16, y, width as u16, 1),
                    position(column),
                ));
                x += width;
            }
            column += glyph.chars().count();
            if x >= usize::from(area.width) {
                break;
            }
        }
        if x < usize::from(area.width) {
            hits.push((
                Rect::new(area.x + x as u16, y, area.width - x as u16, 1),
                position(last),
            ));
        }
        return;
    }
    // A pathological unbroken MIME line should not allocate one Span per
    // byte on every frame. The existing keyboard reader remains available.
    if source.len() > 64 * 1024 {
        return;
    }
    // Tag the actual rendered spans (including cursor/visual boundaries) with
    // character offsets, letting Ratatui do exactly the same word wrapping.
    let gutter_chars = line
        .spans
        .first()
        .map_or(0, |span| span.content.chars().count());
    let mut offset = 0usize;
    let mut spans = Vec::new();
    for span in &line.spans {
        for glyph in span.content.graphemes(true) {
            let style = if offset < gutter_chars {
                Style::default()
            } else {
                let id = (offset - gutter_chars).min(last) + 1;
                Style::default().fg(Color::Rgb((id >> 16) as u8, (id >> 8) as u8, id as u8))
            };
            spans.push(Span::styled(glyph, style));
            offset += glyph.chars().count();
        }
    }
    let scratch = Rect::new(0, 0, area.width, (bottom - top) as u16);
    let mut buffer = Buffer::empty(scratch);
    Paragraph::new(Line::from(spans))
        .wrap(Wrap { trim: false })
        .scroll(((top - visual_row).min(usize::from(u16::MAX)) as u16, 0))
        .render(scratch, &mut buffer);
    for y in 0..scratch.height {
        let mut x = 0;
        let mut end = None;
        while x < scratch.width {
            let cell = &buffer[(x, y)];
            let width = UnicodeWidthStr::width(cell.symbol())
                .max(1)
                .min(usize::from(scratch.width - x)) as u16;
            if let Color::Rgb(r, g, b) = cell.fg {
                let id = (usize::from(r) << 16) | (usize::from(g) << 8) | usize::from(b);
                if id > 0 {
                    let column = id - 1;
                    hits.push((
                        Rect::new(area.x + x, area.y + (top - scroll) as u16 + y, width, 1),
                        position(column),
                    ));
                    end = Some((x + width, column));
                }
            }
            x += width;
        }
        if let Some((x, column)) = end
            && x < scratch.width
        {
            hits.push((
                Rect::new(
                    area.x + x,
                    area.y + (top - scroll) as u16 + y,
                    scratch.width - x,
                    1,
                ),
                position(column),
            ));
        }
    }
}

/// Physical terminal row containing the Vim cursor, including wrapped headers,
/// images, long body lines and the portion of the active line before the cursor.
/// Use exactly the same word-wrap settings as the reader itself.
pub(super) fn reader_visual_cursor_row(
    lines: &[Line<'_>],
    body_start: usize,
    cursor_line: usize,
    width: u16,
) -> Option<usize> {
    let index = body_start.checked_add(cursor_line)?;
    let current = lines.get(index)?;
    let width = width.max(1);
    let preceding_rows = if index == 0 {
        0
    } else {
        Paragraph::new(Text::from(lines[..index].to_vec()))
            .wrap(Wrap { trim: false })
            .line_count(width)
    };

    // The rendered block cursor is a white-on-black cell. Measuring the prefix
    // up to that cell follows the cursor even when a single logical line spans
    // several screen rows. When no cursor cell is present, use its first row.
    let mut prefix = Vec::new();
    for span in &current.spans {
        if span.style == reader_cursor_style() {
            break;
        }
        prefix.push(span.clone());
    }
    let within_line = if prefix.is_empty() {
        0
    } else {
        Paragraph::new(Line::from(prefix))
            .wrap(Wrap { trim: false })
            .line_count(width)
            .saturating_sub(1)
    };
    Some(preceding_rows.saturating_add(within_line))
}

/// Only color *real patch hunks*. An email quote containing `-EIO`, a
/// Markdown `---` divider, or a plain `+text` line is not a Git diff.
/// Quoted patch examples belong to the conversation and use the quote palette;
/// only unquoted, structurally valid patch hunks receive diff colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PatchLineKind {
    Meta,
    Hunk,
    Add,
    Remove,
}

pub(super) fn patch_hunk_counts(line: &str) -> Option<(usize, usize)> {
    let text = line.strip_prefix("@@ -")?;
    let (old, tail) = text.split_once(" +")?;
    let (new, _) = tail.split_once(" @@")?;
    fn parse_range(spec: &str) -> Option<usize> {
        let (start, count) = spec.split_once(',').unwrap_or((spec, "1"));
        start.parse::<usize>().ok()?;
        count.parse::<usize>().ok()
    }
    Some((parse_range(old)?, parse_range(new)?))
}

pub(super) fn is_patch_source(text: &str) -> bool {
    text.starts_with("--- a/") || text == "--- /dev/null"
}
pub(super) fn is_patch_target(text: &str) -> bool {
    text.starts_with("+++ b/") || text == "+++ /dev/null"
}

pub(super) fn classify_patch_lines(lines: &[&str]) -> Vec<Option<PatchLineKind>> {
    classify_patch_lines_with_quotes(lines, false)
}

/// In diff-aware mode, classify quoted patch hunks using the same structural
/// checks as unquoted patches. Each quote depth has an independent boundary so
/// a quoted hunk can never color the author's unquoted reply as an addition.
pub(super) fn classify_patch_lines_with_quotes(
    lines: &[&str],
    quoted_diffs: bool,
) -> Vec<Option<PatchLineKind>> {
    let mut result = Vec::with_capacity(lines.len());
    let mut in_patch = false;
    let mut in_hunk = false;
    let (mut old_left, mut new_left) = (0usize, 0usize);
    let mut current_depth = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let (depth, _) = quote_prefix(line);
        if depth != current_depth {
            // Do not carry Git hunk state across authors/quotation levels.
            current_depth = depth;
            in_patch = false;
            in_hunk = false;
            old_left = 0;
            new_left = 0;
        }
        // Conversation mode treats quoted patches as quotations. Diff-aware
        // mode still checks the hunk structure before enabling diff colors.
        if depth > 0 && !quoted_diffs {
            in_patch = false;
            in_hunk = false;
            result.push(None);
            continue;
        }
        let text = if depth > 0 {
            quoted_patch_payload(line, depth)
        } else {
            *line
        };
        let next_is_target = lines.get(index + 1).is_some_and(|next| {
            let (next_depth, _) = quote_prefix(next);
            if next_depth != depth {
                return false;
            }
            let next_text = if next_depth > 0 {
                quoted_patch_payload(next, next_depth)
            } else {
                *next
            };
            is_patch_target(next_text)
        });
        let kind = if text.starts_with("diff --git ") || is_patch_source(text) && next_is_target {
            in_patch = true;
            in_hunk = false;
            Some(PatchLineKind::Meta)
        } else if depth > 0
            && quoted_diffs
            && !in_patch
            && let Some((old, new)) = patch_hunk_counts(text)
        {
            // Review replies often quote only the hunk, not the diff header.
            in_patch = true;
            old_left = old;
            new_left = new;
            in_hunk = old > 0 || new > 0;
            Some(PatchLineKind::Hunk)
        } else if !in_patch {
            None
        } else if text.starts_with("index ")
            || is_patch_source(text)
            || is_patch_target(text)
            || text.starts_with("new file mode ")
            || text.starts_with("deleted file mode ")
            || text.starts_with("old mode ")
            || text.starts_with("new mode ")
            || text.starts_with("similarity index ")
            || text.starts_with("rename from ")
            || text.starts_with("rename to ")
        {
            in_hunk = false;
            Some(PatchLineKind::Meta)
        } else if let Some((old, new)) = patch_hunk_counts(text) {
            old_left = old;
            new_left = new;
            in_hunk = old > 0 || new > 0;
            Some(PatchLineKind::Hunk)
        } else if in_hunk && text.starts_with('!') {
            // Combined diffs and context diffs have different formats. They
            // need explicit support, not arbitrary +/- colorization.
            in_hunk = false;
            None
        } else if in_hunk {
            let kind = if text.starts_with('+') && new_left > 0 {
                new_left -= 1;
                Some(PatchLineKind::Add)
            } else if text.starts_with('-') && old_left > 0 {
                old_left -= 1;
                Some(PatchLineKind::Remove)
            } else if (text.starts_with(' ') || depth > 0 && text.is_empty())
                && old_left > 0
                && new_left > 0
            {
                // Email clients trim trailing spaces from quoted blank context
                // rows ("> " becomes ">"). The hunk's remaining old/new
                // counts still identify them as context, not a prose boundary.
                old_left -= 1;
                new_left -= 1;
                None
            } else if text.starts_with("\\ No newline at end of file") {
                Some(PatchLineKind::Meta)
            } else {
                // A reply is allowed to contain prose immediately after a
                // quoted patch. Stop highlighting on malformed hunk content.
                in_hunk = false;
                None
            };
            if old_left == 0 && new_left == 0 {
                in_hunk = false;
            }
            kind
        } else {
            if !text.trim().is_empty() && !text.starts_with("\\ No newline") {
                in_patch = false;
            }
            None
        };
        result.push(kind);
    }
    result
}

/// The active diff row uses the same neutral gray as every other Vim row.
/// Normal diff rows keep their red/green backgrounds, while the selected row
/// keeps the diff foreground and uses the theme's current-line background.
pub(super) fn reader_active_diff_bg(theme: &Theme, _diff_bg: Color) -> Color {
    theme.popup_bg
}

/// The line style carries a semantic background across physical wraps without
/// inserting synthetic spaces into the selectable text.
fn diff_row_style(background: Option<Color>, index: usize, view: ReaderView<'_>) -> Style {
    let Some(bg) = background else {
        return Style::default();
    };
    // A Visual selection styles actual text spans only. The row background
    // represents diff semantics (or the neutral current-line highlight).
    let bg = if view.highlights_current_line(index) {
        reader_active_diff_bg(view.theme, bg)
    } else {
        bg
    };
    Style::default().bg(bg)
}

/// Paragraph paints glyphs, not unused cells at the end of a wrapped row.
/// Measure physical rows with its own wrapping rules before filling the
/// background. Skip the extra layout work entirely for ordinary messages.
pub(super) fn diff_background_rows(
    lines: &[Line<'_>],
    width: u16,
    wrap: bool,
) -> Vec<(usize, usize, Color)> {
    let Some(last) = lines.iter().rposition(|line| line.style.bg.is_some()) else {
        return Vec::new();
    };
    let width = width.max(1);
    let mut row = 0usize;
    let mut backgrounds = Vec::new();
    for line in &lines[..=last] {
        let height = if wrap && line.width() > usize::from(width) {
            Paragraph::new(line.clone())
                .wrap(Wrap { trim: false })
                .line_count(width)
                .max(1)
        } else {
            1
        };
        if let Some(bg) = line.style.bg {
            backgrounds.push((row, height, bg));
        }
        row = row.saturating_add(height);
    }
    backgrounds
}

/// Fill unstyled cells *after* Paragraph renders. Its wrapping renderer can
/// reset unused cells (including wide-glyph continuation cells), so painting
/// a Block underneath the paragraph is not sufficient. Keep explicit cell
/// backgrounds for the block cursor, word illumination and Visual selection.
pub(super) fn paint_diff_background_rows(
    frame: &mut Frame<'_>,
    area: Rect,
    scroll: usize,
    rows: &[(usize, usize, Color)],
) {
    let end = scroll.saturating_add(usize::from(area.height));
    let buffer = frame.buffer_mut();
    for &(start, height, bg) in rows {
        let first = start.max(scroll);
        let last = start.saturating_add(height).min(end);
        for row in first..last {
            let y = area.y + (row - scroll) as u16;
            for x in area.x..area.right() {
                let cell = &mut buffer[(x, y)];
                if cell.bg == Color::Reset {
                    cell.bg = bg;
                }
            }
        }
    }
}

pub(super) fn diff_line_style(kind: PatchLineKind, theme: &Theme) -> Style {
    // Blend the addition/removal background with the active theme's surface.
    // Preserves readability on light and dark themes, including TokyoNight.
    let bg = |fg: Color| match (theme.popup_bg, fg) {
        (Color::Rgb(sr, sg, sb), Color::Rgb(fr, fg, fb)) => Color::Rgb(
            mix_channel(sr, fr, 23),
            mix_channel(sg, fg, 23),
            mix_channel(sb, fb, 23),
        ),
        _ => theme.popup_bg,
    };
    match kind {
        PatchLineKind::Meta => theme.accent(),
        PatchLineKind::Hunk => Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
        PatchLineKind::Add => Style::default().fg(theme.unread).bg(bg(theme.unread)),
        PatchLineKind::Remove => Style::default().fg(theme.error).bg(bg(theme.error)),
    }
}

pub(super) fn plain_reader_line(
    text: &str,
    line_index: usize,
    line_count: usize,
    content_width: usize,
    view: ReaderView<'_>,
    diff_kind: Option<PatchLineKind>,
    illuminate_word: Option<&str>,
) -> Line<'static> {
    let ReaderView {
        cursor: reader_cursor,
        column: reader_column,
        visual: reader_visual,
        active: reader_active,
        theme,
        ..
    } = view;
    let (quote_depth, quote_prefix_end) = quote_prefix(text);
    // Conversation mode keeps quotes violet/amber. Diff-aware mode uses
    // classified Git hunks even when they are part of an earlier reply.
    let diff = if quote_depth == 0 || view.quoted_diff_highlighting {
        diff_kind.map(|kind| diff_line_style(kind, theme))
    } else {
        None
    };
    let base = diff.unwrap_or_else(|| {
        if quote_depth > 0 {
            quoted_body_style(quote_depth, theme)
        } else if is_reply_attribution(text) {
            attribution_style(theme)
        } else {
            theme.text()
        }
    });
    let illuminate_ranges = illuminate_word
        .map(|word| word_match_ranges(text, word))
        .unwrap_or_default();
    let mut spans = reader_gutter(line_index, line_count, view);
    let line_len = text.chars().count();
    let view = ReaderView {
        cursor: reader_cursor,
        column: reader_column,
        visual: reader_visual,
        active: reader_active,
        quoted_diff_highlighting: view.quoted_diff_highlighting,
        theme,
    };
    if quote_depth > 0 {
        // Differentiate the `>` markers from the quoted body without losing
        // cursor, visual selection, or illuminated-word highlighting.
        let prefix = &text[..quote_prefix_end];
        spans.extend(reader_fragments(
            prefix,
            quoted_prefix_style(quote_depth, theme),
            0,
            line_len,
            line_index,
            view,
            &illuminate_ranges,
        ));
        spans.extend(reader_fragments(
            &text[quote_prefix_end..],
            base,
            prefix.chars().count(),
            line_len,
            line_index,
            view,
            &illuminate_ranges,
        ));
    } else {
        spans.extend(reader_fragments(
            text,
            base,
            0,
            line_len,
            line_index,
            view,
            &illuminate_ranges,
        ));
    }
    pad_reader_line(
        &mut spans,
        text.chars().count(),
        content_width,
        line_index,
        ReaderView {
            cursor: reader_cursor,
            column: reader_column,
            visual: reader_visual,
            active: reader_active,
            quoted_diff_highlighting: view.quoted_diff_highlighting,
            theme,
        },
        diff.and_then(|style| style.bg),
    );
    Line::from(spans).style(diff_row_style(
        diff.and_then(|style| style.bg),
        line_index,
        view,
    ))
}

pub(super) fn rich_html_line(
    line: &HtmlLine,
    line_index: usize,
    line_count: usize,
    content_width: usize,
    view: ReaderView<'_>,
    diff_kind: Option<PatchLineKind>,
    illuminate_word: Option<&str>,
) -> Line<'static> {
    let ReaderView {
        cursor: reader_cursor,
        column: reader_column,
        visual: reader_visual,
        active: reader_active,
        theme,
        ..
    } = view;
    let mut spans = reader_gutter(line_index, line_count, view);
    let line_len = line
        .spans
        .iter()
        .map(|span| span.text.chars().count())
        .sum::<usize>();
    let line_text = line
        .spans
        .iter()
        .map(|span| span.text.as_str())
        .collect::<String>();
    let illuminate_ranges = illuminate_word
        .map(|word| word_match_ranges(&line_text, word))
        .unwrap_or_default();
    let (quote_depth, quote_prefix_end) = quote_prefix(&line_text);
    let prefix_chars = line_text[..quote_prefix_end].chars().count();
    let attribution = is_reply_attribution(&line_text);
    // HTML-rendered lines may split `>> ` from the text across several
    // spans. Apply the quote color to ALL spans, not just the leading token.
    let diff = if quote_depth == 0 || view.quoted_diff_highlighting {
        diff_kind.map(|kind| diff_line_style(kind, theme))
    } else {
        None
    };
    let quote_color = if quote_depth > 0 && diff.is_none() {
        Some(
            quoted_body_style(quote_depth, theme)
                .fg
                .unwrap_or(theme.visual),
        )
    } else {
        None
    };
    let mut column = 0usize;
    for span in &line.spans {
        let mut style = rich_html_style(&span.style, &span.text, theme);
        if let Some(diff) = diff {
            style = style.fg(diff.fg.unwrap_or(theme.foreground));
            if let Some(bg) = diff.bg {
                style = style.bg(bg);
            }
        } else if let Some(color) = quote_color {
            style = style.fg(color);
        } else if attribution {
            style = attribution_style(theme);
        }
        let view = ReaderView {
            cursor: reader_cursor,
            column: reader_column,
            visual: reader_visual,
            active: reader_active,
            quoted_diff_highlighting: view.quoted_diff_highlighting,
            theme,
        };
        let marker_len = prefix_chars
            .saturating_sub(column)
            .min(span.text.chars().count());
        if quote_depth > 0 && marker_len > 0 {
            // Use a UTF-8-safe boundary: the quote prefix can end halfway
            // through an HTML span that also contains multibyte text.
            let boundary = span
                .text
                .char_indices()
                .nth(marker_len)
                .map_or(span.text.len(), |(byte, _)| byte);
            let (marker, body) = span.text.split_at(boundary);
            spans.extend(reader_fragments(
                marker,
                quoted_prefix_style(quote_depth, theme),
                column,
                line_len,
                line_index,
                view,
                &illuminate_ranges,
            ));
            spans.extend(reader_fragments(
                body,
                style,
                column + marker_len,
                line_len,
                line_index,
                view,
                &illuminate_ranges,
            ));
        } else {
            spans.extend(reader_fragments(
                &span.text,
                style,
                column,
                line_len,
                line_index,
                view,
                &illuminate_ranges,
            ));
        }
        column = column.saturating_add(span.text.chars().count());
    }
    pad_reader_line(
        &mut spans,
        column,
        content_width,
        line_index,
        ReaderView {
            cursor: reader_cursor,
            column: reader_column,
            visual: reader_visual,
            active: reader_active,
            quoted_diff_highlighting: view.quoted_diff_highlighting,
            theme,
        },
        diff.and_then(|style| style.bg),
    );
    Line::from(spans).style(diff_row_style(
        diff.and_then(|style| style.bg),
        line_index,
        view,
    ))
}

pub(super) fn reader_gutter(
    line_index: usize,
    line_count: usize,
    view: ReaderView<'_>,
) -> Vec<Span<'static>> {
    if !view.active {
        return Vec::new();
    }
    let digits = line_count.max(1).to_string().len().max(4);
    let number = if line_index == view.cursor {
        line_index.saturating_add(1)
    } else {
        line_index.abs_diff(view.cursor)
    };
    vec![Span::styled(
        format!("{number:>digits$} "),
        reader_number_style(line_index, view),
    )]
}

/// Shared by the incoming and outgoing readers, regardless of gutter width.
pub(super) fn reader_number_style(line_index: usize, view: ReaderView<'_>) -> Style {
    if view.active && line_index == view.cursor {
        if view.visual.is_some() {
            Style::default()
                .fg(view.theme.visual)
                .add_modifier(Modifier::BOLD)
        } else {
            view.theme.accent()
        }
    } else {
        view.theme.muted()
    }
}

pub(super) fn reader_fragments(
    text: &str,
    style: Style,
    global_start: usize,
    line_len: usize,
    line_index: usize,
    view: ReaderView<'_>,
    illuminate_ranges: &[(usize, usize)],
) -> Vec<Span<'static>> {
    let ReaderView {
        cursor: reader_cursor,
        column: reader_column,
        visual: reader_visual,
        active: reader_active,
        theme,
        ..
    } = view;
    if text.is_empty() {
        return Vec::new();
    }
    let len = text.chars().count();
    let global_end = global_start.saturating_add(len);
    let mut boundaries = vec![global_start, global_end];

    let selected_columns =
        reader_visual.and_then(|selection| selection.columns_for_line(line_index, line_len));
    if let Some((start, end)) = selected_columns {
        boundaries.push(start.max(global_start).min(global_end));
        boundaries.push(end.saturating_add(1).max(global_start).min(global_end));
    }
    if reader_active && line_index == reader_cursor {
        boundaries.push(reader_column.max(global_start).min(global_end));
        boundaries.push(
            reader_column
                .saturating_add(1)
                .max(global_start)
                .min(global_end),
        );
    }
    for &(start, end) in illuminate_ranges {
        if start < global_end && end > global_start {
            boundaries.push(start.max(global_start).min(global_end));
            boundaries.push(end.max(global_start).min(global_end));
        }
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut out = Vec::new();
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end || start < global_start || end > global_end {
            continue;
        }
        let mut fragment_style = style;
        if view.highlights_current_line(line_index) {
            // Diff semantics remain tinted, but selection gets a stronger
            // background than ordinary additions/removals.
            let bg = fragment_style
                .bg
                .map(|diff_bg| reader_active_diff_bg(theme, diff_bg))
                .unwrap_or(theme.popup_bg);
            fragment_style = fragment_style.bg(bg);
        }
        if illuminate_ranges
            .iter()
            .any(|&(match_start, match_end)| start >= match_start && start < match_end)
        {
            // vim-illuminate delegates the actual reference appearance to the
            // active Neovim colorscheme. Mirror that here by deriving a cool,
            // low-contrast reference background from the mail theme's surface
            // and border colours instead of using accent/muted colours. This
            // matches the #3b4261-style reference highlight used by TokyoNight
            // without adding an underline that the user's Neovim view does not.
            fragment_style = fragment_style.bg(reader_illuminate_bg(theme));
        }
        if selected_columns.is_some_and(|(selected_start, selected_end)| {
            start >= selected_start && start <= selected_end
        }) {
            fragment_style = theme.visual_selection(fragment_style);
        }
        // Keep the Vim block cursor visually independent from theme selection
        // colours. A white block mirrors the reader/editor cursor users expect
        // and remains obvious even when the current line or Visual selection
        // uses a blue/purple background.
        if reader_active && line_index == reader_cursor && start == reader_column {
            fragment_style = reader_cursor_style();
        }
        out.push(Span::styled(
            char_slice(text, start - global_start, end - global_start)
                .replace('\t', crate::app::COMPOSE_TAB_SPACES),
            fragment_style,
        ));
    }
    out
}

pub(super) fn reader_word_at(text: &str, line_index: usize, column: usize) -> Option<String> {
    let line = text.lines().nth(line_index)?;
    let chars = line.chars().collect::<Vec<_>>();
    let current = *chars.get(column)?;
    if !crate::app::vim::is_word_char(current) {
        return None;
    }

    let mut start = column;
    while start > 0 && crate::app::vim::is_word_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = column + 1;
    while end < chars.len() && crate::app::vim::is_word_char(chars[end]) {
        end += 1;
    }
    Some(chars[start..end].iter().collect())
}

pub(super) fn word_match_ranges(text: &str, word: &str) -> Vec<(usize, usize)> {
    let chars = text.chars().collect::<Vec<_>>();
    let needle = word.chars().collect::<Vec<_>>();
    if needle.is_empty() || chars.len() < needle.len() {
        return Vec::new();
    }

    let mut matches = Vec::new();
    for start in 0..=chars.len() - needle.len() {
        let end = start + needle.len();
        if chars[start..end] != needle[..]
            || start > 0 && crate::app::vim::is_word_char(chars[start - 1])
            || end < chars.len() && crate::app::vim::is_word_char(chars[end])
        {
            continue;
        }
        matches.push((start, end));
    }
    matches
}

pub(super) fn reader_illuminate_bg(theme: &Theme) -> Color {
    match (theme.popup_bg, theme.border) {
        (Color::Rgb(sr, sg, sb), Color::Rgb(br, bg, bb)) => Color::Rgb(
            mix_channel(sr, br, 82),
            mix_channel(sg, bg, 82),
            mix_channel(sb, bb, 82),
        ),
        _ => Color::Rgb(59, 66, 97),
    }
}

pub(super) fn mix_channel(from: u8, to: u8, toward_to_percent: u16) -> u8 {
    let toward_to_percent = toward_to_percent.min(100);
    let toward_from_percent = 100 - toward_to_percent;
    ((u16::from(from) * toward_from_percent + u16::from(to) * toward_to_percent + 50) / 100) as u8
}

pub(super) fn reader_cursor_style() -> Style {
    Style::default()
        .fg(Color::Black)
        .bg(Color::White)
        .add_modifier(Modifier::BOLD)
}

pub(super) fn pad_reader_line(
    spans: &mut Vec<Span<'static>>,
    content_len: usize,
    content_width: usize,
    line_index: usize,
    view: ReaderView<'_>,
    diff_background: Option<Color>,
) {
    let ReaderView {
        cursor: reader_cursor,
        column: reader_column,
        active: reader_active,
        theme,
        ..
    } = view;
    // Padding is never part of a Vim text selection, even for V or for
    // blank lines. In Visual mode retain the original diff background,
    // not the Normal-mode current-line tint. Keep padding for the cursor.
    if (line_index != reader_cursor || !reader_active) && diff_background.is_none() {
        return;
    }
    let mut style = theme.text();
    if let Some(bg) = diff_background {
        style = style.bg(bg);
    }
    if view.highlights_current_line(line_index) {
        style = style.bg(diff_background
            .map(|bg| reader_active_diff_bg(theme, bg))
            .unwrap_or(theme.popup_bg));
    }
    // The cursor uses character offsets, but padding uses terminal cells.
    // Tabs, CJK and combining characters can have different widths.
    let gutter = spans
        .first()
        .filter(|_| reader_active)
        .map_or(0, Span::width);
    let used = spans
        .iter()
        .map(Span::width)
        .sum::<usize>()
        .saturating_sub(gutter);
    let padding = content_width
        .saturating_sub(used)
        .max(usize::from(content_len == 0));
    if padding == 0 {
        return;
    }

    // Empty lines (and any future cursor position in trailing padding) have no
    // text fragment in which to draw the block cursor. Split the padding around
    // the cursor cell so the cursor remains visible instead of disappearing.
    let cursor_in_padding = reader_active
        && line_index == reader_cursor
        && reader_column >= content_len
        && reader_column < content_len.saturating_add(padding);
    if !cursor_in_padding {
        spans.push(Span::styled(" ".repeat(padding), style));
        return;
    }

    let before = reader_column.saturating_sub(content_len);
    if before > 0 {
        spans.push(Span::styled(" ".repeat(before), style));
    }
    spans.push(Span::styled(" ", reader_cursor_style()));
    let after = padding.saturating_sub(before.saturating_add(1));
    if after > 0 {
        spans.push(Span::styled(" ".repeat(after), style));
    }
}

pub(super) fn char_slice(text: &str, start: usize, end: usize) -> String {
    text.chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

pub(super) fn rich_html_style(
    style: &HtmlSpanStyle,
    text: &str,
    theme: &crate::theme::Theme,
) -> Style {
    // Sender CSS is designed for a graphical page whose light/dark surface we
    // do not control. Importing literal foreground colours into a themed TUI
    // causes exactly the failure seen in dark-mode mail (white table text on a
    // light selected/current-line background). Keep the sender's *semantics*
    // -- strong, emphasis, links, code, images -- but let the terminal theme
    // own foreground/background colours.
    let mut rendered = if is_box_drawing_span(text) {
        theme.border()
    } else {
        theme.text()
    };
    if style.link.is_some() {
        rendered = rendered
            .fg(theme.accent)
            .add_modifier(Modifier::UNDERLINED | Modifier::BOLD);
    } else if style.bold {
        rendered = rendered.fg(theme.unread).add_modifier(Modifier::BOLD);
    }
    if style.image.is_some() {
        rendered = if style.link.is_some() {
            theme
                .accent()
                .add_modifier(Modifier::UNDERLINED | Modifier::BOLD)
        } else {
            theme.muted().add_modifier(Modifier::ITALIC)
        };
    }
    if style.italic {
        rendered = rendered.add_modifier(Modifier::ITALIC);
    }
    if style.strikeout {
        rendered = theme.error().add_modifier(Modifier::CROSSED_OUT);
    }
    if style.code {
        rendered = rendered.bg(theme.popup_bg);
    }
    rendered
}

pub(super) fn is_box_drawing_span(text: &str) -> bool {
    let mut saw_box = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if matches!(
            ch,
            '─' | '│'
                | '┌'
                | '┐'
                | '└'
                | '┘'
                | '├'
                | '┤'
                | '┬'
                | '┴'
                | '┼'
                | '╭'
                | '╮'
                | '╰'
                | '╯'
                | '═'
                | '║'
                | '╔'
                | '╗'
                | '╚'
                | '╝'
                | '╠'
                | '╣'
                | '╦'
                | '╩'
                | '╬'
        ) {
            saw_box = true;
        } else {
            return false;
        }
    }
    saw_box
}
