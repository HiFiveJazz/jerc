//! Outgoing email review layout and rendering.

use super::*;
use crate::app::SendPreviewMode;

/// Wrap a styled logical line without discarding spaces or losing its MIME
/// renderer's colors. Use the same word/Unicode boundaries as the editor.
pub(super) fn wrap_review_line(line: Line<'static>, width: usize, output: &mut Vec<Line<'static>>) {
    let plain = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>();
    let rows = crate::app::compose_body_rows(&plain, width);
    let line_style = line.style;
    let mut chars = line.spans.iter().flat_map(|span| {
        span.content
            .chars()
            .map(move |ch| (ch, line_style.patch(span.style)))
    });
    let mut position = 0;
    for row in rows {
        for _ in position..row.start {
            let _ = chars.next();
        }
        let mut spans: Vec<Span<'static>> = Vec::new();
        for (ch, style) in chars.by_ref().take(row.end.saturating_sub(row.start)) {
            if let Some(last) = spans.last_mut().filter(|last| last.style == style) {
                last.content.to_mut().push(ch);
            } else {
                spans.push(Span::styled(ch.to_string(), style));
            }
        }
        position = row.end;
        output.push(Line::from(spans).style(line_style));
    }
}

fn build_send_review_headers(
    composer: &crate::app::Composer,
    from: &str,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    for (label, value) in [
        ("From", from),
        ("To", composer.to.as_str()),
        ("Cc", composer.cc.as_str()),
        ("Bcc", composer.bcc.as_str()),
        ("Subject", composer.subject.as_str()),
    ] {
        let value = if value.trim().is_empty() {
            "—"
        } else {
            value
        };
        wrap_review_line(
            Line::from(vec![
                Span::styled(format!("{label:<8} "), theme.muted()),
                Span::styled(value.to_owned(), theme.accent()),
            ]),
            width,
            &mut rows,
        );
    }
    let mut filenames = compose_attachment_names(composer);
    filenames.extend(
        composer
            .send_preview
            .document
            .forwarded_attachments
            .iter()
            .filter(|name| !composer.draft_attachment_names.contains(name))
            .cloned(),
    );
    let files = if filenames.is_empty() {
        "none".to_owned()
    } else {
        filenames.join(" · ")
    };
    wrap_review_line(
        Line::styled(
            format!("Attachments ({})  {files}", filenames.len()),
            if filenames.is_empty() {
                theme.muted()
            } else {
                theme.accent()
            },
        ),
        width,
        &mut rows,
    );
    if composer.missing_attachment_reminder() {
        wrap_review_line(
            Line::styled("Attachment mentioned but none added", theme.error()),
            width, &mut rows,
        );
    }
    rows
}

fn append_send_html_rows(source: &str, theme: &Theme, width: usize, rows: &mut Vec<Line<'static>>) {
    let (_, lines, _) = crate::mail::render_html_for_terminal(source, width);
    for line in lines {
        let spans = line
            .spans
            .into_iter()
            .map(|span| {
                let style = rich_html_style(&span.style, &span.text, theme);
                Span::styled(span.text, style)
            })
            .collect::<Vec<_>>();
        wrap_review_line(Line::from(spans), width, rows);
    }
}

fn build_send_review_rows(
    composer: &crate::app::Composer,
    theme: &Theme,
    width: usize,
    quoted_diff_highlighting: bool,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    if composer.send_preview.mode == SendPreviewMode::Html
        && let Some((before, attribution, source, after)) = composer.reply_html_review_parts()
    {
        // Render the actual received HTML, not an HTML conversion of the
        // flattened plain quotation. Keep the editable reply around it.
        for line in before.lines() {
            wrap_review_line(
                Line::raw(line.replace('\t', crate::app::COMPOSE_TAB_SPACES)),
                width,
                &mut rows,
            );
        }
        wrap_review_line(
            Line::styled(attribution.to_owned(), attribution_style(theme)),
            width,
            &mut rows,
        );
        append_send_html_rows(source, theme, width, &mut rows);
        for line in after.lines() {
            wrap_review_line(
                Line::raw(line.replace('\t', crate::app::COMPOSE_TAB_SPACES)),
                width,
                &mut rows,
            );
        }
    } else if composer.send_preview.mode == SendPreviewMode::Html {
        // Only generate a plain-to-HTML projection while building the HTML
        // layout. Ordinary drafts never retain a second full body string.
        let generated;
        let source = if let Some(source) = composer.send_preview.document.html_source.as_deref() {
            source
        } else {
            generated = composer.plain_review_html();
            &generated
        };
        append_send_html_rows(source, theme, width, &mut rows);
    } else {
        let lines = composer.plain_review_lines();
        let texts: Vec<String> = lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
            .collect();
        let text_refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let diffs = classify_patch_lines_with_quotes(&text_refs, quoted_diff_highlighting);
        // Use the ordinary rich reader's quote, attribution, URL and diff
        // styles. Disable its cursor/gutter here: the review adds those after
        // wrapping, so both its navigation and current line remain accurate.
        let view = ReaderView {
            cursor: 0,
            column: 0,
            visual: None,
            active: false,
            quoted_diff_highlighting,
            theme,
        };
        for (index, line) in lines.iter().enumerate() {
            let styled = rich_html_line(line, index, lines.len(), 0, view, diffs[index], None);
            wrap_review_line(styled, width, &mut rows);
        }
    }
    // An empty HTML alternative still has a readable plain-text fallback.
    if rows.is_empty() {
        for line in composer.outgoing_plain_body().split('\n') {
            wrap_review_line(
                Line::raw(
                    line.trim_end_matches('\r')
                        .replace('\t', crate::app::COMPOSE_TAB_SPACES),
                ),
                width,
                &mut rows,
            );
        }
    }
    if rows.is_empty() {
        rows.push(Line::raw(""));
    }
    rows
}

// Headers stay pinned; only the body participates in reader navigation.
pub(super) fn send_review_area(viewport: Rect, header_count: usize) -> Rect {
    let mut area = centered_rect(viewport, viewport.width.saturating_sub(4).min(100), 88);
    let minimum_height = header_count.saturating_add(6);
    if area.height >= 5 && area.width >= 8 && usize::from(area.height) < minimum_height {
        let height = u16::try_from(minimum_height)
            .unwrap_or(u16::MAX)
            .min(viewport.height);
        area.y = viewport.y + viewport.height.saturating_sub(height) / 2;
        area.height = height;
    }
    area
}

pub(crate) fn send_review_mouse_position(
    app: &App,
    viewport: Rect,
    x: u16,
    y: u16,
) -> Option<crate::app::ReaderPosition> {
    let composer = app
        .composer
        .as_ref()
        .filter(|composer| composer.confirm_send)?;
    let layout = &composer.send_preview.layout;
    let area = send_review_area(viewport, layout.headers.len());
    let inner = Block::default().borders(Borders::ALL).inner(area);
    if layout.width != inner.width || layout.height == 0 {
        return None;
    }
    let header_height = layout
        .headers
        .len()
        .min(usize::from(inner.height.saturating_sub(4)));
    let body_y = inner.y + header_height as u16 + 1;
    let left = inner.x.saturating_add(layout.gutter as u16);
    if x < left || x >= inner.right() || y < body_y || usize::from(y - body_y) >= layout.height {
        return None;
    }
    let index = layout.top + usize::from(y - body_y);
    let line = layout.rows.get(index)?;
    let cell = usize::from(x - left);
    let mut width = 0usize;
    let mut column = 0usize;
    for span in &line.spans {
        for glyph in span.content.graphemes(true) {
            width += UnicodeWidthStr::width(glyph);
            if cell < width {
                return Some(crate::app::ReaderPosition {
                    line: index,
                    column,
                });
            }
            column += glyph.chars().count();
        }
    }
    Some(crate::app::ReaderPosition {
        line: index,
        column: column.saturating_sub(1),
    })
}

/// Keep rendering and mouse hit detection in sync with the configured key.
pub(super) fn send_review_schedule_label(app: &App) -> String {
    crate::app::SEND_PREVIEW_HELP_ENTRIES
        .iter()
        .find(|entry| entry.description == "schedule outgoing email")
        .map_or_else(
            || "[s]chedule".to_owned(),
            |entry| {
                let key = app.keymap.display_key("compose_review", entry);
                if key == "s" {
                    "[s]chedule".to_owned()
                } else {
                    format!("Schedule ({key})")
                }
            },
        )
}

pub(super) fn draw_send_confirmation(frame: &mut Frame<'_>, app: &mut App) {
    let schedule_label = send_review_schedule_label(app);
    let theme = app.theme().clone();
    let quoted_diff_highlighting = app.quoted_diff_highlighting;
    let from = app
        .account()
        .map(|account| account.from.clone())
        .unwrap_or_default();
    let policy = app
        .account()
        .and_then(|account| account.openpgp.as_ref())
        .map(|config| config.mode);
    let Some(composer) = app
        .composer
        .as_mut()
        .filter(|composer| composer.confirm_send)
    else {
        return;
    };
    let title = if let Some(plan) = &composer.send_preview.autocrypt {
        if plan.encrypted() {
            " Review Outgoing Email — Encrypted "
        } else {
            " Review Outgoing Email — Unencrypted "
        }
    } else if composer.require_openpgp
        || policy.is_some_and(|mode| mode != crate::openpgp::EncryptionMode::Automatic)
    {
        " Review Outgoing Email — OpenPGP required "
    } else if policy.is_some() {
        " Review Outgoing Email — Autocrypt "
    } else {
        match composer.send_preview.mode {
            SendPreviewMode::Html => " Review Outgoing Email — HTML ",
            SendPreviewMode::Plain => " Review Outgoing Email — Plain ",
        }
    };
    let mut area = send_review_area(frame.area(), 0);
    if area.height < 5 || area.width < 8 {
        composer.send_preview.layout.height = 0;
        popup_inner(frame, &theme, area, title, theme.accent());
        return;
    }
    let inner_width = area.width.saturating_sub(2);
    if composer.send_preview.layout.width != inner_width
        || composer.send_preview.layout.rows.is_empty()
    {
        composer.clear_preview_visual();
        composer.send_preview.layout.headers =
            build_send_review_headers(composer, &from, &theme, usize::from(inner_width));
        // Cache visual rows, including the plain projection used by shared Vim
        // word/paragraph motions. Only rebuild on width or representation changes.
        let mut gutter = 4usize.min(usize::from(inner_width - 1));
        loop {
            let width = usize::from(inner_width).saturating_sub(gutter).max(1);
            let rows = build_send_review_rows(composer, &theme, width, quoted_diff_highlighting);
            let needed = usize::from(relative_number_width(rows.len()))
                .max(gutter)
                .min(usize::from(inner_width - 1));
            if needed == gutter {
                // Build the navigation projection directly: avoid allocating
                // a temporary String per row and a Vec just to join them.
                let mut text = String::new();
                for (index, line) in rows.iter().enumerate() {
                    if index != 0 {
                        text.push('\n');
                    }
                    for span in &line.spans {
                        text.push_str(span.content.as_ref());
                    }
                }
                composer.send_preview.layout.text = text;
                composer.send_preview.layout.rows = rows;
                composer.send_preview.layout.gutter = gutter;
                break;
            }
            gutter = needed;
        }
        composer.send_preview.layout.width = inner_width;
    }
    // Expand the popup before clipping headers on a short terminal. If even
    // the full terminal cannot fit them, reserve a body row and say so.
    area = send_review_area(frame.area(), composer.send_preview.layout.headers.len());
    let inner = popup_inner(frame, &theme, area, title, theme.accent());
    let header_capacity = usize::from(inner.height.saturating_sub(4));
    let header_height = composer
        .send_preview
        .layout
        .headers
        .len()
        .min(header_capacity);
    let clipped = composer.send_preview.layout.headers.len() > header_capacity;
    for (index, line) in composer
        .send_preview
        .layout
        .headers
        .iter()
        .take(header_height)
        .enumerate()
    {
        let row = Rect::new(inner.x, inner.y + index as u16, inner.width, 1);
        if clipped && index + 1 == header_height {
            frame.render_widget(
                Paragraph::new("More headers — enlarge terminal").style(theme.muted()),
                row,
            );
        } else {
            frame.render_widget(Paragraph::new(line.clone()).style(theme.text()), row);
        }
    }
    let separator_y = inner.y + header_height as u16;
    let body_y = separator_y + 1;
    frame.render_widget(
        Paragraph::new("─".repeat(usize::from(inner.width))).style(theme.border()),
        Rect::new(inner.x, separator_y, inner.width, 1),
    );
    let height = usize::from(inner.bottom().saturating_sub(2).saturating_sub(body_y));
    composer.update_preview_viewport(height);
    let rows = &composer.send_preview.layout.rows;
    let current = composer.send_preview.navigation.row;
    let view = ReaderView {
        cursor: current,
        column: composer.send_preview.navigation.column,
        visual: composer.preview_visual_range(),
        active: true,
        quoted_diff_highlighting,
        theme: &theme,
    };
    for (index, line) in rows
        .iter()
        .enumerate()
        .skip(composer.send_preview.layout.top)
        .take(height)
    {
        let active = index == current;
        let number = relative_number(index, current);
        let digits = composer.send_preview.layout.gutter.saturating_sub(1);
        let number = format!("{:>digits$} ", truncate_display_width(&number, digits));
        let mut spans = vec![Span::styled(number, reader_number_style(index, view))];
        let len = line
            .spans
            .iter()
            .map(|span| span.content.chars().count())
            .sum::<usize>();
        let mut start = 0;
        for span in &line.spans {
            spans.extend(reader_fragments(
                &span.content,
                span.style,
                start,
                len,
                index,
                view,
                &[],
            ));
            start += span.content.chars().count();
        }
        if active && len == 0 {
            spans.push(Span::styled(" ", reader_cursor_style()));
        }
        let row = Rect::new(
            inner.x,
            body_y + (index - composer.send_preview.layout.top) as u16,
            inner.width,
            1,
        );
        let style = if view.highlights_current_line(index) {
            editor_current_line_style(&theme)
        } else if let Some(bg) = line.style.bg {
            theme.text().bg(bg)
        } else {
            theme.text()
        };
        frame.render_widget(Paragraph::new(Line::from(spans)).style(style), row);
    }
    draw_send_review_buttons(frame, &theme,
        Rect::new(inner.x, inner.bottom() - 2, inner.width, 2), &schedule_label);
}

#[cfg(test)]
mod tests;
