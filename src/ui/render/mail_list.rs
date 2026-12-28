//! Mail list rendering.

use super::*;

pub(super) fn draw_mailboxes(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    app.set_mailbox_view_height(usize::from(area.height.max(1)));
    let theme = app.theme();
    let account = app.account().expect("account exists");
    frame.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(if app.mailbox_resizing {
            theme.accent()
        } else {
            theme.border()
        });
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if account.mailboxes.is_empty() {
        let text = if account.connecting || account.mailboxes_loading {
            "Loading mailboxes…"
        } else {
            "No mailboxes"
        };
        frame.render_widget(Paragraph::new(text).style(theme.muted()), inner);
        return;
    }

    let height = usize::from(inner.height.max(1));
    let start = account
        .mailbox_view_offset
        .min(account.mailboxes.len().saturating_sub(1));
    let end = start.saturating_add(height).min(account.mailboxes.len());
    let width = usize::from(inner.width);
    let lines = account.mailboxes[start..end]
        .iter()
        .enumerate()
        .map(|(visible_index, mailbox)| {
            let absolute_index = start + visible_index;
            let unread = account.displayed_mailbox_unread(mailbox);
            let count = if !mailbox.counts_known {
                "…".to_owned()
            } else if unread > 0 {
                unread.to_string()
            } else {
                String::new()
            };
            let style = if absolute_index == account.mailbox_index {
                theme.current_line()
            } else {
                theme.text()
            };
            let name = if absolute_index == account.mailbox_index
                && let Some(view) = app.global_view.as_ref()
            {
                if view.inbox_only { "UNIFIED INBOX" } else { "GLOBAL SEARCH" }
            } else { mailbox.name.as_str() };
            let name = super::common::mailbox_display_name(name);
            let name = if app.mailbox_icons {
                let icon = match mailbox.role {
                    MailboxRole::Inbox => "󰇮",
                    MailboxRole::Drafts => "󱞁",
                    MailboxRole::Sent => "󰒊",
                    MailboxRole::Archive => "󰀼",
                    MailboxRole::Junk => "󰒃",
                    MailboxRole::Trash => "󰩹",
                    MailboxRole::Other => "󰉋",
                };
                format!("{icon} {name}")
            } else { name.to_owned() };
            Line::styled(mailbox_row_text(&name, &count, width), style)
        })
        .collect::<Vec<_>>();

    frame.render_widget(Paragraph::new(Text::from(lines)).style(theme.text()), inner);
}

/// Visual ranges use the muted selection background; gutter markers remain
/// purple and persistent Space marks retain the theme's accent.
pub(super) fn visual_row_style(theme: &Theme, unread: bool) -> Style {
    let base = if unread { theme.unread() } else { theme.text() };
    theme.visual_selection(base)
}

/// Editor/reader current-line background without the list row's bold weight.
pub(super) fn editor_current_line_style(theme: &Theme) -> Style {
    theme.text().bg(theme.popup_bg)
}

pub(super) fn browser_row_style(
    theme: &Theme,
    mode: VisualSelectionStyle,
    visual: bool,
    marked: bool,
    active: bool,
    unread: bool,
) -> Style {
    if active && unread {
        theme.unread().bg(theme.popup_bg)
    } else if active {
        theme.current_line()
    } else if mode == VisualSelectionStyle::Row && visual {
        visual_row_style(theme, unread)
    } else if mode == VisualSelectionStyle::Row && marked {
        theme.selected()
    } else if unread {
        theme.unread()
    } else {
        theme.text()
    }
}

pub(super) fn selection_check_style(
    theme: &Theme,
    mode: VisualSelectionStyle,
    visual: bool,
    marked: bool,
    active: bool,
) -> Style {
    if mode == VisualSelectionStyle::Row && marked && !visual && !active {
        // Persistent Space marks still use the bright accent fill.
        Style::default()
            .fg(theme.selected_fg)
            .add_modifier(Modifier::BOLD)
    } else if visual {
        Style::default()
            .fg(theme.visual)
            .add_modifier(Modifier::BOLD)
    } else if marked {
        theme.accent()
    } else {
        Style::default() // Keep the parent row's unread/current-line color.
    }
}

/// Shared thin selection marker for attachments and the mail number column.
pub(super) fn browser_gutter(theme: &Theme, visual: bool, marked: bool) -> Span<'static> {
    Span::styled(
        if visual || marked { "▍" } else { "▏" },
        if visual {
            Style::default().fg(theme.visual)
        } else if marked {
            theme.accent()
        } else {
            theme.border()
        },
    )
}

/// Contacts share the mail marker's size and colors but never draw a
/// continuous line through unmarked rows.
pub(super) fn contact_gutter(theme: &Theme, visual: bool, marked: bool) -> Span<'static> {
    if visual || marked {
        browser_gutter(theme, visual, marked)
    } else {
        Span::raw(" ")
    }
}

/// Reserve the marker cell in the message number column, but never draw
/// a rule through unselected rows, even when the mailbox sidebar is hidden.
pub(super) fn mail_gutter(theme: &Theme, visual: bool, marked: bool) -> Span<'static> {
    if visual || marked {
        browser_gutter(theme, visual, marked)
    } else {
        Span::raw(" ")
    }
}

/// Use terminal-width-safe arrows, with no additional column or row. Counts
/// are known members, not necessarily the complete server conversation.
fn thread_subject_prefix(row: crate::threading::ThreadRow, width: usize) -> String {
    use crate::threading::ThreadRow;
    let (arrow, count) = match row {
        ThreadRow::Plain => return String::new(),
        ThreadRow::Child { last } => {
            return if width >= 6 {
                if last { "  └─ " } else { "  ├─ " }.to_owned()
            } else {
                String::new()
            };
        }
        ThreadRow::Collapsed(count) => ("▸", count),
        ThreadRow::Expanded(count) => ("▾", count),
    };
    let prefix = format!("{arrow} {count} ");
    if unicode_width::UnicodeWidthStr::width(prefix.as_str()) < width {
        prefix
    } else if width >= 3 {
        format!("{arrow} ")
    } else {
        String::new()
    }
}

pub(super) fn draw_messages(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    frame.render_widget(Clear, area);

    let search_editing = app.account().is_some_and(|account| account.search_editing);
    let search_split = if search_editing && area.height > 1 {
        Some(
            Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(1)])
                .split(area),
        )
    } else {
        None
    };
    let list_area = search_split.as_ref().map_or(area, |chunks| chunks[1]);
    if let Some(chunks) = &search_split {
        let query = app
            .account()
            .map_or("", |account| account.search_query.as_str());
        draw_search_header(frame, chunks[0], query, app);
    }

    // Cached rows remain normal interactive mail rows. Sync is a footer-only
    // activity; don't reserve a row or visually disable the message list.
    app.set_message_view_height(usize::from(list_area.height.max(1)));
    let theme = app.theme();
    let account = app.account().expect("account exists");
    let search_query = account.search_query.as_str();
    let visible = account.visible_message_indices_shared();
    let selected_position = visible
        .iter()
        .position(|&index| index == account.message_index);

    if visible.is_empty() {
        let message = if account.native_view.is_some() && !account.syncing_with_server() {
            " No server results.".to_owned()
        } else if !search_query.is_empty() && account.native_view.is_none() {
            format!(" No loaded messages match /{search_query}")
        } else if account.syncing_with_server() {
            // An empty *cached* mailbox is not proof the server mailbox is
            // empty. The footer spinner already indicates background work.
            String::new()
        } else {
            format!(
                " No messages in {}.",
                account.current_mailbox.as_deref().unwrap_or("mailbox")
            )
        };
        frame.render_widget(Paragraph::new(message).style(theme.muted()), list_area);
        return;
    }

    let height = usize::from(list_area.height.max(1));
    let current_position = selected_position.unwrap_or(0);
    // Inspect only the few rows around the viewport. The old code allocated a
    // height vector and checked attachments for every loaded message per draw.
    let (start, end) = message_list_viewport(
        &visible,
        account.message_view_offset,
        current_position,
        height,
        |index| {
            let message = &account.messages[index];
            if message.has_attachment(account.bodies.get(&message.id)) {
                2
            } else {
                1
            }
        },
    );
    // Resolve the visual range once; calling message_is_visual_selected() for
    // every row previously rebuilt and searched the entire filtered index list.
    let visual_range = message_list_visual_range(&visible, app.visual_anchor, selected_position);
    let thread_rows = account.inline_thread_rows_shared();
    draw_mail_rows(frame, app, list_area, visible.len(), start..end, current_position, |position| {
        let index = visible[position];
        let message = &account.messages[index];
        MailRow {
            message,
            body: account.bodies.get(&message.id),
            visual_selected: visual_range.is_some_and(|(first, last)| (first..=last).contains(&position)),
            marked: app.message_marked.contains(&message.id),
            thread: thread_rows.get(position).filter(|(i, _)| *i == index)
                .map_or(crate::threading::ThreadRow::Plain, |(_, marker)| *marker),
            flags: account.display_flag_colors(message),
        }
    });
    if let Some(account) = app.account_mut() {
        account.message_view_offset = start;
    }
}

/// A row is identified by its source-specific projection, but rendered once.
struct MailRow<'a> {
    message: &'a crate::model::MessageSummary,
    body: Option<&'a crate::model::MessageBody>,
    visual_selected: bool,
    marked: bool,
    thread: crate::threading::ThreadRow,
    flags: MessageFlags,
}

fn draw_mail_rows<'a>(
    frame: &mut Frame<'_>,
    app: &App,
    list_area: Rect,
    len: usize,
    range: std::ops::Range<usize>,
    current_position: usize,
    row_at: impl Fn(usize) -> MailRow<'a>,
) {
    let theme = app.theme();
    let number_width = relative_number_width(len);
    let message_columns = mail_columns(len, list_area.width);
    let column_areas = Layout::horizontal(message_columns)
        .spacing(1)
        .split(list_area);
    // Borrow the final sender cell for the flag; leave the existing separator
    // empty so terminals can render a wider Nerd Font glyph. Keep the subject
    // and all thread/mouse coordinates unchanged.
    let sender_area = column_areas[2];
    let subject_area = column_areas[3];
    let flag_x = (sender_area.width > 0
        && subject_area.width > 0
        && subject_area.x.saturating_sub(sender_area.right()) == 1)
        .then(|| sender_area.right() - 1);
    let sender_width = usize::from(sender_area.width).saturating_sub(usize::from(flag_x.is_some()));
    // Use the actual subject width to preserve wide emoji graphemes.
    let subject_width = column_areas
        .get(3)
        .map_or(0, |area| usize::from(area.width));
    let rows = range.clone().map(|position| {
        let MailRow { message, body, visual_selected, marked, thread, .. } = row_at(position);
        let number = relative_number(position, current_position);
        let is_selected = visual_selected || marked;
        let current = position == current_position;
        let unread_mark = if is_selected {
            "✓"
        } else if message.flags.contains(MessageFlags::SEEN) {
            " "
        } else {
            "●"
        };
        let attachment_mark = message.has_attachment(body);
        let mark = Line::from(vec![
            Span::styled(
                unread_mark,
                selection_check_style(
                    theme,
                    app.visual_selection_style,
                    visual_selected,
                    marked,
                    current,
                ),
            ),
            if attachment_mark {
                Span::styled(
                    "⧉",
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::raw(" ")
            },
        ]);
        let sender = if message.from_name.is_empty() {
            message.from_address.as_str()
        } else {
            message.from_name.as_str()
        };
        let style = browser_row_style(
            theme,
            app.visual_selection_style,
            visual_selected,
            marked,
            current,
            message.unread(),
        );
        // Borrow unchanged subjects and strings from the message. Own text
        // only when normalization or display-width truncation actually changes it.
        let prefix = thread_subject_prefix(thread, subject_width);
        let remaining = subject_width.saturating_sub(UnicodeWidthStr::width(prefix.as_str()));
        let subject = match subject_for_list_cow(&message.subject) {
            std::borrow::Cow::Borrowed(subject) => truncate_display_width_cow(subject, remaining),
            std::borrow::Cow::Owned(normalized) => std::borrow::Cow::Owned(
                truncate_display_width_cow(&normalized, remaining).into_owned(),
            ),
        };
        let mut spans = Vec::with_capacity(2);
        if !prefix.is_empty() {
            spans.push(Span::styled(prefix, theme.accent()));
        }
        spans.push(Span::raw(subject));
        let subject_line = Line::from(spans);
        let subject_cell = if attachment_mark {
            let subtitle = body.map_or_else(
                || attachment_subtitle(&message.attachment_names_hint),
                |body| attachment_subtitle(&body.attachment_names),
            );
            Cell::from(Text::from(vec![
                subject_line,
                Line::styled(
                    truncate_display_width(&subtitle, subject_width),
                    theme.muted(),
                ),
            ]))
        } else {
            Cell::from(subject_line)
        };
        // Keep the mailbox border intact. The thin purple selection marker
        // occupies the first cell to its right, followed by aligned numbers.
        let number_line = Line::from(vec![
            mail_gutter(theme, visual_selected, marked),
            Span::raw(format!(
                "{number:>width$}",
                width = usize::from(number_width)
            )),
        ]);
        let number_cell = if attachment_mark {
            let subtitle_gutter = Line::from(mail_gutter(theme, visual_selected, marked));
            Cell::from(Text::from(vec![number_line, subtitle_gutter]))
        } else {
            Cell::from(number_line)
        };
        Row::new(vec![
            number_cell,
            Cell::from(mark),
            Cell::from(truncate_display_width_cow(sender, sender_width)),
            subject_cell,
            Cell::from(message.date_label.as_ref()),
        ])
        .height(if attachment_mark { 2 } else { 1 })
        .style(style)
    });

    let table = Table::new(rows, message_columns)
        .style(theme.text())
        .column_spacing(1);
    // Paint every selected terminal row, including table gaps and attachment
    // subtitles. Visual ranges are muted; independently marked rows use the accent.
    if app.visual_selection_style == VisualSelectionStyle::Row {
        let mut y = list_area.y;
        for position in range.clone() {
            let MailRow { message, body, visual_selected: visual, marked, .. } = row_at(position);
            let row_height = if message.has_attachment(body) { 2 } else { 1 };
            if (visual || marked) && y < list_area.bottom() {
                let current = position == current_position;
                let style = if current {
                    browser_row_style(
                        theme,
                        app.visual_selection_style,
                        visual,
                        marked,
                        true,
                        message.unread(),
                    )
                } else if visual {
                    visual_row_style(theme, message.unread())
                } else {
                    theme.selected()
                };
                frame.render_widget(
                    Block::default().style(style),
                    Rect::new(
                        list_area.x,
                        y,
                        list_area.width,
                        row_height.min(list_area.bottom().saturating_sub(y)),
                    ),
                );
            }
            y = y.saturating_add(row_height);
        }
    }
    frame.render_widget(table, list_area);
    // Paint after the table so row styles cannot replace the flag foreground.
    // The cell immediately to its right remains the original empty separator.
    if let Some(x) = flag_x {
        let mut y = list_area.y;
        for position in range {
            if y >= list_area.bottom() {
                break;
            }
            let MailRow { message, body, flags, .. } = row_at(position);
            if let Some(flag) = flag_icon_span(
                flags,
                app.flag_icon_style,
                app.flag_palette,
                theme,
            ) {
                frame.buffer_mut()[(x, y)]
                    .set_symbol(flag.content.as_ref())
                    .set_style(flag.style);
            }
            let row_height = if message.has_attachment(body) {
                2
            } else {
                1
            };
            y = y.saturating_add(row_height);
        }
    }
}

/// Compute the same terminal-row-aware viewport as the original list without
/// allocating a row-height vector or visiting messages far from the viewport.
pub(super) fn message_list_viewport(
    visible: &[usize],
    offset: usize,
    current_position: usize,
    height: usize,
    mut row_height: impl FnMut(usize) -> usize,
) -> (usize, usize) {
    mail_row_viewport(visible.len(), offset, current_position, height, |position| row_height(visible[position]))
}

fn mail_row_viewport(
    len: usize,
    offset: usize,
    current_position: usize,
    height: usize,
    mut row_height: impl FnMut(usize) -> usize,
) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    let current = current_position.min(len - 1);
    let min_start = offset.min(len - 1).min(current);
    let mut start = current;
    let mut used = row_height(current);
    while start > min_start {
        let previous = row_height(start - 1);
        if used.saturating_add(previous) > height {
            break;
        }
        used += previous;
        start -= 1;
    }
    let mut end = start;
    used = 0;
    while end < len {
        let next = row_height(end);
        if used.saturating_add(next) > height {
            break;
        }
        used += next;
        end += 1;
    }
    if end == start {
        end = (start + 1).min(len);
    }
    (start, end)
}

/// Cross-folder results use the regular mail browser's columns, relative
/// numbering and unread styling. Their protocol identities stay separate.
pub(super) fn draw_global_messages(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    frame.render_widget(Clear, area);
    let Some(view) = app.global_view.as_ref() else { return; };
    let theme = app.theme();
    let list_area = if view.editing && area.height > 1 {
        let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(area);
        draw_search_prompt(frame, chunks[0], &view.query, theme);
        chunks[1]
    } else { area };
    let height = usize::from(list_area.height.max(1));
    if view.rows.is_empty() {
        frame.render_widget(Paragraph::new(" No cached matches").style(theme.muted()), list_area);
        if let Some(view) = app.global_view.as_mut() {
            view.height = height;
            view.scroll = 0;
        }
        return;
    }
    let row_at = |position: usize| {
        let hit = &view.rows[position];
        let account = &app.accounts[hit.account];
        let message = account.cached_folder_summary(&hit.mailbox, &hit.summary.id)
            .unwrap_or(&hit.summary);
        MailRow {
            message,
            body: account.cached_folder_body(&hit.mailbox, &message.id),
            visual_selected: view.in_visual_range(position),
            marked: view.marked.contains(&position),
            thread: crate::threading::ThreadRow::Plain,
            flags: if account.current_mailbox.as_deref() == Some(hit.mailbox.as_str()) {
                account.display_flag_colors(message)
            } else { message.flags },
        }
    };
    let row_height = |position| {
        let row = row_at(position);
        if row.message.has_attachment(row.body) { 2 } else { 1 }
    };
    let mut offset = crate::app::navigation::reveal_row(view.scroll, view.selected, height,
        view.rows.len().saturating_sub(height), 3);
    let guard = 3.min(height.saturating_sub(1) / 2);
    let last = view.selected.saturating_add(guard).min(view.rows.len() - 1);
    let mut occupied = (offset..=last).map(&row_height).sum::<usize>();
    while occupied > height && offset < view.selected {
        occupied = occupied.saturating_sub(row_height(offset));
        offset += 1;
    }
    let (start, end) = mail_row_viewport(view.rows.len(), offset, view.selected, height, row_height);
    draw_mail_rows(frame, app, list_area, view.rows.len(), start..end, view.selected, row_at);
    if let Some(view) = app.global_view.as_mut() {
        view.height = height;
        view.scroll = start;
    }
}

pub(super) fn mail_columns(len: usize, width: u16) -> [Constraint; 5] {
    // Preserve the proportional sender column on narrow panes, but give
    // extra space to subjects rather than senders on wide panes.
    let sender = if width > 100 {
        Constraint::Length(28)
    } else {
        Constraint::Percentage(28)
    };
    [
        Constraint::Length(relative_number_width(len).saturating_add(1)),
        Constraint::Length(2),
        sender,
        Constraint::Min(12),
        Constraint::Length(6),
    ]
}

/// Map a physical row in the mail pane to the same projected message used
/// by the renderer, including the second row of attachment-bearing mail.
pub(crate) fn message_mouse_delta(app: &App, area: Rect, row: u16) -> Option<isize> {
    message_mouse_row(app, area, row).map(|(delta, _, _)| delta)
}

fn message_mouse_row(app: &App, area: Rect, row: u16) -> Option<(isize, usize, bool)> {
    let account = app.account()?;
    if account.search_editing || row < area.y || row >= area.bottom() {
        return None;
    }
    let visible = account.visible_message_indices_shared();
    let current = visible
        .iter()
        .position(|&index| index == account.message_index)
        .unwrap_or(0);
    let row_height = |index: usize| {
        let message = &account.messages[index];
        if message.has_attachment(account.bodies.get(&message.id)) {
            2
        } else {
            1
        }
    };
    let (start, end) = message_list_viewport(
        &visible,
        account.message_view_offset,
        current,
        usize::from(area.height),
        row_height,
    );
    let mut offset = usize::from(row - area.y);
    for (position, &index) in visible.iter().enumerate().take(end).skip(start) {
        let height = row_height(index);
        if offset < height {
            return Some((position as isize - current as isize, position, offset == 0));
        }
        offset -= height;
    }
    None
}

pub(crate) fn thread_arrow_at(app: &App, area: Rect, column: u16, row: u16) -> bool {
    let Some((_, position, true)) = message_mouse_row(app, area, row) else {
        return false;
    };
    let Some(account) = app.account() else {
        return false;
    };
    let visible = account.visible_message_indices_shared();
    let columns = Layout::horizontal(mail_columns(visible.len(), area.width))
        .spacing(1)
        .split(area);
    let subject = columns[3];
    column == subject.x
        && subject.width >= 3
        && account
            .inline_thread_rows_shared()
            .get(position)
            .is_some_and(|(index, marker)| {
                visible.get(position) == Some(index)
                    && matches!(
                        marker,
                        crate::threading::ThreadRow::Collapsed(_)
                            | crate::threading::ThreadRow::Expanded(_)
                    )
            })
}

/// Positions are indices in the filtered/sorted view, not message IDs.
pub(super) fn message_list_visual_range(
    visible: &[usize],
    anchor: Option<usize>,
    current_position: Option<usize>,
) -> Option<(usize, usize)> {
    let anchor = anchor?;
    let current_position = current_position?;
    let anchor_position = visible.iter().position(|&index| index == anchor)?;
    Some((
        anchor_position.min(current_position),
        anchor_position.max(current_position),
    ))
}

/// Attachment chips share the same left edge as the first subject character.
pub(super) fn attachment_subtitle(names: &[String]) -> String {
    if names.is_empty() {
        "Attachment".to_owned()
    } else {
        names
            .iter()
            .take(2)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[cfg(test)]
mod thread_badge_tests;
