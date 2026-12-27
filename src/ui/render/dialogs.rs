//! Dialogs rendering.

use super::*;

/// Shared compact two-button confirmation. The caller owns the action and
/// this renderer only draws the same themed layout in each context.
pub(super) fn draw_short_confirmation(
    frame: &mut Frame<'_>,
    theme: &Theme,
    width: u16,
    title: &str,
    message: &str,
    border: Style,
    destructive: bool,
) {
    let area = short_confirmation_area(frame.area(), width);
    let inner = popup_inner(frame, theme, area, title, border);
    if inner.width < 10 || inner.height < 3 {
        return;
    }
    frame.render_widget(
        Paragraph::new(truncate_display_width(message, usize::from(inner.width)))
            .alignment(Alignment::Center)
            .style(theme.text()),
        Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
    );
    let (yes_style, no_style) = if destructive {
        // Reuse the same button palette as destructive mail confirmations.
        (destructive_button_style(theme), theme.current_line())
    } else {
        (setup_button_style(theme), destructive_button_style(theme))
    };
    draw_confirmation_buttons(
        frame,
        theme,
        Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 2),
        yes_style,
        no_style,
    );
}

fn short_confirmation_area(viewport: Rect, width: u16) -> Rect {
    let width = viewport.width.min(width);
    let height = viewport.height.min(7);
    Rect::new(
        viewport.x + viewport.width.saturating_sub(width) / 2,
        viewport.y + viewport.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

/// Yes saves the draft; No discards it. Esc returns to editing.
pub(super) fn draw_compose_exit_prompt(frame: &mut Frame<'_>, theme: &Theme) {
    draw_short_confirmation(
        frame,
        theme,
        62,
        " Save unsent email? ",
        "Save this email to Drafts before closing?",
        theme.border(),
        false,
    );
}

/// The saved draft stays visible behind the confirmation popup.
pub(super) fn draw_draft_resume_confirmation(frame: &mut Frame<'_>, theme: &Theme) {
    draw_short_confirmation(
        frame,
        theme,
        68,
        " Continue saved draft? ",
        "Continue composing this saved email?",
        theme.border(),
        false,
    );
}

pub(super) fn draw_remove_account_confirmation(frame: &mut Frame<'_>, app: &App) {
    let Some(name) = app.remove_account_confirmation.as_ref() else {
        return;
    };
    draw_delete_account_confirmation(frame, app.theme(), name);
}

fn draw_delete_account_confirmation(frame: &mut Frame<'_>, theme: &Theme, name: &str) {
    draw_short_confirmation(
        frame,
        theme,
        68,
        " Delete Email Account ",
        &format!("Delete email account {name:?} from jerc?"),
        theme.error(),
        true,
    );
}

// The rendered button rectangles are also the mouse hit targets.
fn action_button_regions(area: Rect, labels: (&str, &str)) -> Option<[Rect; 2]> {
    if area.height < 2 || area.width == 0 {
        return None;
    }
    let gap = 3u16.min(area.width.saturating_sub(2));
    let button_width = (UnicodeWidthStr::width(labels.0).max(UnicodeWidthStr::width(labels.1))
        as u16)
        .max(11)
        .min(area.width.saturating_sub(gap) / 2);
    if button_width == 0 {
        return None;
    }
    let total = button_width * 2 + gap;
    let x = area.x + area.width.saturating_sub(total) / 2;
    let y = area.y.saturating_add(1);
    Some([
        Rect::new(x, y, button_width, 1),
        Rect::new(x + button_width + gap, y, button_width, 1),
    ])
}

/// Use intrinsic label widths instead of three equally sized buttons.
/// A narrow review can fit all three default labels in just 34 columns.
/// When the full labels will not fit, use compact, legible action names.
pub(super) fn send_review_buttons(area: Rect, schedule_label: &str) -> [(Rect, &str); 3] {
    let full = ["Send (Enter)", schedule_label.trim(), "Edit (Esc)"];
    let full_width = full
        .iter()
        .map(|label| UnicodeWidthStr::width(*label))
        .sum::<usize>();
    let width = usize::from(area.width);
    let labels = if full_width.saturating_add(2) <= width {
        full
    } else if width >= 20 {
        ["Send", "Schedule", "Edit"]
    } else if width >= 15 {
        ["Send", "Sched", "Edit"]
    } else {
        ["S", "Sc", "E"]
    };
    let label_widths = labels.map(UnicodeWidthStr::width);
    let content_width = label_widths.iter().sum::<usize>();
    let gap = (width.saturating_sub(content_width) / 2).min(2);
    let padding = (width.saturating_sub(content_width + gap * 2) / 6).min(1);
    let total = content_width + gap * 2 + padding * 6;
    let mut x = usize::from(area.x) + width.saturating_sub(total) / 2;
    std::array::from_fn(|i| {
        let button_width = label_widths[i] + padding * 2;
        let left = (x as u16).min(area.right());
        let rect = Rect::new(
            left,
            area.y.saturating_add(1),
            (button_width as u16).min(area.right().saturating_sub(left)),
            1,
        );
        x += button_width + gap;
        (rect, labels[i])
    })
}

pub(super) fn draw_send_review_buttons(
    frame: &mut Frame<'_>,
    theme: &Theme,
    area: Rect,
    schedule_label: &str,
) {
    frame.render_widget(
        Paragraph::new("─".repeat(usize::from(area.width))).style(theme.border()),
        Rect::new(area.x, area.y, area.width, 1),
    );
    for (index, (rect, label)) in send_review_buttons(area, schedule_label).into_iter().enumerate() {
        frame.render_widget(
            Paragraph::new(label)
                .alignment(Alignment::Center)
                .style(if index == 0 {
                    setup_button_style(theme)
                } else {
                    theme.current_line()
                }),
            rect,
        );
    }
}

fn popup_button_footer(area: Rect, min_width: u16, min_height: u16) -> Option<Rect> {
    let inner = Block::default().borders(Borders::ALL).inner(area);
    if inner.width < min_width || inner.height < min_height {
        return None;
    }
    Some(Rect::new(
        inner.x,
        inner.bottom().saturating_sub(2),
        inner.width,
        2,
    ))
}

fn review_layout() -> Layout {
    Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
}

fn mail_review_layout() -> Layout {
    Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
}

/// Translate a click on the topmost supported confirmation into its existing
/// keyboard action. Never accept clicks on the separator, gap, or background.
pub(crate) fn confirmation_mouse_key(
    app: &App,
    viewport: Rect,
    x: u16,
    y: u16,
) -> Option<crossterm::event::KeyCode> {
    use crossterm::event::KeyCode;
    let yes_no = (" [Y]es ", " [N]o ");
    let yes_no_keys = [KeyCode::Char('y'), KeyCode::Char('n')];
    let short = |width| popup_button_footer(short_confirmation_area(viewport, width), 10, 3);
    let review = || {
        let inner = Block::default()
            .borders(Borders::ALL)
            .inner(centered_rect(viewport, 86, 72));
        if inner.width < 10 || inner.height < 5 {
            return None;
        }
        Some(review_layout().split(inner)[3])
    };
    let (footer, labels, keys) = if let Some(dialog) = app.patch_dialog.as_ref() {
        if app.attachment_destination_picker.is_some()
            || dialog.stage != crate::app::Stage::ConfirmQuit
        {
            return None;
        }
        let area = super::patches::patch_quit_area(viewport, app.theme());
        (popup_button_footer(area, 1, 2)?, yes_no, yes_no_keys)
    } else if app.setup.is_some() {
        return None;
    } else if app.draft_resume_prompt_open() {
        (short(68)?, yes_no, yes_no_keys)
    } else if app.detach_confirmation.is_some() && app.contacts_modal.is_none() {
        (review()?, yes_no, yes_no_keys)
    } else if let Some(modal) = app.contacts_modal.as_ref() {
        if modal.help || modal.edit.is_some() || !modal.confirm_delete {
            return None;
        }
        (review()?, yes_no, yes_no_keys)
    } else if let Some(composer) = app.composer.as_ref() {
        if composer.sending {
            return None;
        }
        if composer.exit_prompt {
            (short(62)?, yes_no, yes_no_keys)
        } else if composer.confirm_send && !composer.help_visible {
            let area = super::send_review::send_review_area(
                viewport,
                composer.send_preview.layout.headers.len(),
            );
            // An unrendered or resized review must not accept a stale click.
            if area.width < 8
                || area.height < 5
                || composer.send_preview.layout.width != area.width.saturating_sub(2)
            {
                return None;
            }
            let footer = popup_button_footer(area, 6, 3)?;
            let schedule_label = super::send_review::send_review_schedule_label(app);
            return send_review_buttons(footer, &schedule_label)
                .iter()
                .zip([KeyCode::Enter, KeyCode::Char('s'), KeyCode::Esc])
                .find_map(|((rect, _), key)| {
                    (x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom())
                        .then_some(key)
                });
        } else {
            return None;
        }
    } else if app.remove_account_confirmation.is_some() {
        (short(68)?, yes_no, yes_no_keys)
    } else if app.confirmation.is_some() {
        let area = centered_rect(viewport, viewport.width.saturating_sub(4).min(118), 76);
        let inner = Block::default().borders(Borders::ALL).inner(area);
        if inner.width < 10 || inner.height < 6 {
            return None;
        }
        (mail_review_layout().split(inner)[4], yes_no, yes_no_keys)
    } else if app.help_visible
        || app.theme_picker_visible
        || app.attachment_picker_visible
        || app.manual_review_visible
    {
        return None;
    } else if app.show_startup_warnings && !app.notices.confirming.is_empty() && !app.notices.help {
        (short(68)?, yes_no, yes_no_keys)
    } else {
        return None;
    };
    action_button_regions(footer, labels)?
        .iter()
        .zip(keys)
        .find_map(|(rect, key)| {
            (x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()).then_some(key)
        })
}

/// Shared Yazi-style review: simple, aligned item numbers without a visual
/// selection gutter. The list is for reviewing, not selecting, its contents.
pub(super) fn review_item_line(
    number: usize,
    digits: usize,
    item: &str,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let prefix = format!(" {number:>digits$}  ");
    let available = width.saturating_sub(UnicodeWidthStr::width(prefix.as_str()));
    Line::from(vec![
        Span::styled(prefix, theme.muted()),
        Span::styled(truncate_display_width(item, available), theme.text()),
    ])
}

/// Shared horizontal rule and centered Yes/No buttons for confirmation popups.
/// The calling dialog decides which action is destructive.
pub(super) fn draw_confirmation_buttons(
    frame: &mut Frame<'_>,
    theme: &Theme,
    area: Rect,
    yes_style: Style,
    no_style: Style,
) {
    draw_action_buttons(
        frame,
        theme,
        area,
        yes_style,
        no_style,
        (" [Y]es ", " [N]o "),
    );
}

pub(super) fn draw_action_buttons(
    frame: &mut Frame<'_>,
    theme: &Theme,
    area: Rect,
    yes_style: Style,
    no_style: Style,
    labels: (&str, &str),
) {
    if area.height < 2 || area.width == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new("─".repeat(usize::from(area.width))).style(theme.border()),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let Some([yes, no]) = action_button_regions(area, labels) else {
        return;
    };
    frame.render_widget(
        Paragraph::new(labels.0)
            .alignment(Alignment::Center)
            .style(yes_style),
        yes,
    );
    frame.render_widget(
        Paragraph::new(labels.1)
            .alignment(Alignment::Center)
            .style(no_style),
        no,
    );
}

/// Shared Yazi-style review: visible item list, scroll position, and the same
/// filled action treatment as the setup wizard. No action is taken by drawing.
pub(super) fn draw_review_dialog(
    frame: &mut Frame<'_>,
    theme: &Theme,
    title: &str,
    explanation: &str,
    items: &[String],
    scroll: usize,
) {
    let area = centered_rect(frame.area(), 86, 72);
    let inner = popup_inner(frame, theme, area, &format!(" {title} "), theme.error());
    if inner.width < 10 || inner.height < 5 {
        return;
    }
    let chunks = review_layout().split(inner);
    frame.render_widget(
        Paragraph::new(truncate_display_width(
            explanation,
            usize::from(chunks[0].width),
        ))
        .style(theme.text()),
        chunks[0],
    );
    let capacity = usize::from(chunks[1].height);
    let start = scroll.min(items.len().saturating_sub(capacity));
    let digits = items.len().max(1).to_string().len();
    for (offset, item) in items.iter().skip(start).take(capacity).enumerate() {
        let row = Rect::new(chunks[1].x, chunks[1].y + offset as u16, chunks[1].width, 1);
        frame.render_widget(
            Paragraph::new(review_item_line(
                start + offset + 1,
                digits,
                item,
                usize::from(row.width),
                theme,
            )),
            row,
        );
    }
    frame.render_widget(
        Paragraph::new(format!(
            " {} items  ·  {}–{}",
            items.len(),
            if items.is_empty() { 0 } else { start + 1 },
            (start + capacity).min(items.len()),
        ))
        .style(theme.muted()),
        chunks[2],
    );
    draw_confirmation_buttons(
        frame,
        theme,
        chunks[3],
        destructive_button_style(theme),
        theme.current_line(),
    );
}

/// Give subjects and sender addresses their own columns. Both fields are
/// truncated independently, so a long subject never hides the address.
fn mail_review_column_widths(width: usize, digits: usize) -> (usize, usize) {
    let prefix = UnicodeWidthStr::width(format!(" {:>digits$}  ", 1).as_str());
    let content = width.saturating_sub(prefix + 2);
    let sender_width = (content * 40 / 100).max(14).min(content.saturating_sub(8));
    (content.saturating_sub(sender_width), sender_width)
}

fn mail_review_line(
    number: Option<usize>,
    digits: usize,
    subject: &str,
    address: &str,
    width: usize,
    theme: &Theme,
    active: bool,
) -> Line<'static> {
    let (subject_width, sender_width) = mail_review_column_widths(width, digits);
    let prefix = number.map_or_else(
        || " ".repeat(digits + 3),
        |number| format!(" {number:>digits$}  "),
    );
    let subject = truncate_display_width(subject, subject_width);
    let subject_padding =
        " ".repeat(subject_width.saturating_sub(UnicodeWidthStr::width(subject.as_str())));
    let address = truncate_display_width(address, sender_width);
    let (dim, regular) = if active {
        (theme.current_line(), theme.current_line())
    } else {
        (theme.muted(), theme.text())
    };
    Line::from(vec![
        Span::styled(prefix, dim),
        Span::styled(format!("{subject}{subject_padding}"), regular),
        Span::raw("  "),
        Span::styled(address, dim),
    ])
}

/// Action-specific title and colors; archive warnings use the configured
/// yellow and deletion keeps the destructive palette.
fn mail_review_presentation(theme: &Theme, archive: bool) -> (&'static str, Style, Style) {
    if archive {
        (
            " Archive Emails ",
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(theme.popup_bg)
                .bg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            " Delete Emails ",
            theme.error(),
            destructive_button_style(theme),
        )
    }
}

/// Mail reviews use the same current-line highlight as the inbox. The modal
/// remains read-only: moving its cursor does not change which messages act.
fn draw_mail_review_dialog(
    frame: &mut Frame<'_>,
    theme: &Theme,
    explanation: &str,
    items: &[MailReviewItem],
    selected: usize,
    archive: bool,
) {
    let area = centered_rect(
        frame.area(),
        frame.area().width.saturating_sub(4).min(118),
        76,
    );
    let (title, border, yes_style) = mail_review_presentation(theme, archive);
    let inner = popup_inner(frame, theme, area, title, border);
    if inner.width < 10 || inner.height < 6 {
        return;
    }
    let chunks = mail_review_layout().split(inner);
    frame.render_widget(
        Paragraph::new(truncate_display_width(
            explanation,
            usize::from(chunks[0].width),
        ))
        .style(theme.text()),
        chunks[0],
    );
    let digits = items.len().max(1).to_string().len();
    let header = mail_review_line(
        None,
        digits,
        "Subject",
        "From",
        usize::from(chunks[1].width),
        theme,
        false,
    );
    frame.render_widget(Paragraph::new(header).style(theme.muted()), chunks[1]);

    let capacity = usize::from(chunks[2].height);
    let selected = selected.min(items.len().saturating_sub(1));
    let window = centered_list_window(selected, items.len(), capacity);
    let end = window.end;
    let start = window.start;
    for (row_index, item_index) in (start..end).enumerate() {
        let item = &items[item_index];
        let active = item_index == selected;
        let row = Rect::new(
            chunks[2].x,
            chunks[2].y + row_index as u16,
            chunks[2].width,
            1,
        );
        frame.render_widget(
            Paragraph::new(mail_review_line(
                Some(item_index + 1),
                digits,
                &item.subject,
                &item.from_address,
                usize::from(row.width),
                theme,
                active,
            ))
            .style(if active {
                theme.current_line()
            } else {
                theme.text()
            }),
            row,
        );
    }
    frame.render_widget(
        Paragraph::new(format!(
            " {} email{}  ·  {}–{} of {}",
            items.len(),
            if items.len() == 1 { "" } else { "s" },
            if items.is_empty() { 0 } else { start + 1 },
            end,
            items.len(),
        ))
        .style(theme.muted()),
        chunks[3],
    );
    draw_confirmation_buttons(frame, theme, chunks[4], yes_style, theme.current_line());
}

pub(super) fn draw_confirmation(frame: &mut Frame<'_>, app: &App) {
    let Some(confirmation) = app.confirmation.as_ref() else {
        return;
    };
    draw_mail_review_dialog(
        frame,
        app.theme(),
        &confirmation.prompt,
        &confirmation.items,
        confirmation.review.position,
        confirmation.is_archive(),
    );
}

pub(super) fn draw_detach_confirmation(frame: &mut Frame<'_>, app: &App) {
    let Some(confirmation) = app.detach_confirmation.as_ref() else {
        return;
    };
    let names = confirmation
        .paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>();
    draw_review_dialog(
        frame,
        app.theme(),
        "Detach attachments",
        "Remove these attachments from the outgoing message?",
        &names,
        confirmation.review.position,
    );
}

#[cfg(test)]
mod tests;
