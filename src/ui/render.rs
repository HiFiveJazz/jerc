use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, List, ListItem, Paragraph, Row, Table, TableState, Wrap,
};
use ratatui_image::Image as TerminalImage;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{
    App, CONTACT_HELP_ENTRIES, ComposeField, ComposeMode, DESTINATION_HELP_ENTRIES, HelpEntry,
    MailReviewItem, NOTICE_HELP_ENTRIES, PICKER_HELP_ENTRIES, ReaderSelection, ranked_help_matches,
};
use crate::config::VisualSelectionStyle;
use crate::model::{HtmlLine, HtmlSpanStyle, MessageFlags};
use crate::theme::Theme;

/// Reader cursor and appearance state shared by the plain-text and HTML
/// rendering paths. Keeping it together avoids argument-order mistakes.
#[derive(Clone, Copy)]
struct ReaderView<'a> {
    cursor: usize,
    column: usize,
    visual: Option<ReaderSelection>,
    active: bool,
    quoted_diff_highlighting: bool,
    theme: &'a Theme,
}

impl ReaderView<'_> {
    fn highlights_current_line(self, line: usize) -> bool {
        self.active && self.cursor == line && self.visual.is_none()
    }
}

// Feature renderers share the original theme and layout helpers through this
// module. Keep the entry point here so overlay stacking remains explicit.
mod attachments;
mod common;
mod compose;
mod contacts;
mod dialogs;
mod flag_colors;
mod help;
mod mail_list;
use self::flag_colors::{draw_flag_picker, flag_icon_span};
mod notices;
mod patches;
use self::patches::draw_patch_dialog;
mod quote;
mod reader;
mod send_review;
mod schedule;
mod setup;
mod status;
mod toasts;

use self::attachments::*;
use self::common::*;
pub(crate) use self::compose::compose_mouse_field;
use self::compose::*;
pub(crate) use self::contacts::contact_suggestion_mouse;
use self::contacts::*;
pub(crate) use self::dialogs::confirmation_mouse_key;
use self::dialogs::*;
pub(crate) use self::help::help_mouse_entry;
use self::help::*;
use self::mail_list::*;
pub(crate) use self::mail_list::{message_mouse_delta, thread_arrow_at};
use self::notices::*;
use self::quote::*;
use self::reader::*;
pub(crate) use self::send_review::send_review_mouse_position;
use self::send_review::*;
use self::setup::*;
use self::status::*;

pub fn draw(frame: &mut Frame<'_>, app: &mut App) {
    app.refresh_toasts(std::time::Instant::now());
    app.reader_mouse_links.active = false;
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(frame.area());

    draw_tabs(frame, app, outer[0]);
    draw_main(frame, app, outer[1]);
    draw_status(frame, app, outer[2]);

    if app.show_startup_warnings {
        draw_notices(frame, app);
    }
    if app.manual_review_visible {
        draw_manual_review(frame, app);
    }
    if app.attachment_picker_visible {
        draw_attachments(frame, app);
        if app.attachment_destination_picker.is_some() {
            draw_attachment_destination_picker(frame, app);
        }
    }
    if app.flag_picker.is_some() {
        draw_flag_picker(frame, app);
    }
    if app.help_visible {
        // Above the attachment viewer; otherwise `?` was hidden behind it.
        draw_help(frame, app);
    }
    if app.theme_picker_visible {
        draw_theme_picker(frame, app);
    }
    if app.confirmation.is_some() {
        draw_confirmation(frame, app);
    }
    if app.remove_account_confirmation.is_some() {
        draw_remove_account_confirmation(frame, app);
    }
    if app.composer.is_some() {
        draw_composer(frame, app);
        if app
            .composer
            .as_ref()
            .is_some_and(|composer| composer.exit_prompt)
        {
            draw_compose_exit_prompt(frame, app.theme());
        } else if app
            .composer
            .as_ref()
            .is_some_and(|composer| composer.confirm_send)
        {
            draw_send_confirmation(frame, app);
            if app
                .composer
                .as_ref()
                .is_some_and(|composer| composer.help_visible)
            {
                draw_compose_help(frame, app);
            }
        } else if app
            .composer
            .as_ref()
            .is_some_and(|composer| composer.help_visible)
        {
            draw_compose_help(frame, app);
        } else if app
            .composer
            .as_ref()
            .is_some_and(|composer| composer.attachment_manager_open)
        {
            draw_compose_attachment_manager(frame, app);
        } else if app
            .composer
            .as_ref()
            .is_some_and(|composer| composer.file_picker.is_some())
        {
            draw_compose_file_picker(frame, app);
        } else if app
            .composer
            .as_ref()
            .is_some_and(|composer| composer.advanced_headers_open)
        {
            draw_compose_advanced_options(frame, app);
        }
    }
    if app.setup.is_some() {
        draw_setup_wizard(frame, app);
    }
    if app.contacts_modal.is_some() {
        draw_contacts(frame, app);
    } else if app.composer.is_some() {
        draw_contact_suggestions(frame, app);
    }
    if app.detach_confirmation.is_some() {
        draw_detach_confirmation(frame, app);
    }
    if app.patch_dialog.is_some() {
        if app.attachment_destination_picker.is_some() {
            draw_attachment_destination_picker(frame, app);
        } else {
            draw_patch_dialog(frame, app);
        }
    }
    if app.draft_resume_prompt_open() {
        draw_draft_resume_confirmation(frame, app.theme());
    }
    if let Some(prompt) = &app.crypto_prompt {
        let theme = app.theme();
        let area = centered_rect(frame.area(), 76, 65);
        let inner = popup_inner(frame, theme, area, "OpenPGP fingerprints", theme.border());
        let mut lines = vec![
            Line::raw(format!("Contact: {}", prompt.contact)),
            Line::raw(format!(
                "Your fingerprint: {}",
                prompt.own.as_deref().unwrap_or("not generated yet")
            )),
        ];
        if let Some(peer) = &prompt.peer {
            lines.push(Line::raw(format!("{}: {}", peer.source, peer.fingerprint)));
            if let Some(replacement) = &peer.replacement {
                lines.push(Line::raw(format!("WARNING: changed key: {replacement}")));
            }
            lines.push(Line::raw(
                "Confirm fingerprint through a separate trusted channel.",
            ));
            lines.push(Line::raw(format!("Enter fingerprint: {}", prompt.input)));
            lines.push(Line::raw("Enter verify · Esc close"));
        } else {
            lines.push(Line::raw(
                "No key learned. Ctrl-w: query recipient domain via WKD.",
            ));
            lines.push(Line::raw("Esc close"));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .style(theme.popup())
                .wrap(Wrap { trim: false }),
            inner,
        );
    }
    if let Some((area, can_copy)) = app.text_mouse_menu_view(frame.area()) {
        let theme = app.theme();
        let inner = popup_inner(frame, theme, area, "", theme.border());
        let hovered = app.text_mouse_menu_hover(frame.area());
        for (row, (label, enabled)) in [(" Copy", can_copy), (" Select All", true)]
            .into_iter()
            .enumerate()
        {
            let row = row as u16;
            let mut style = theme.popup();
            if !enabled {
                // Muted, but without DIM (some terminals darken it twice).
                style = style.fg(theme.muted);
            } else if hovered == Some(row) {
                // Only the background changes: keep the normal text color.
                style = theme.visual_selection(style);
            }
            let area = Rect::new(inner.x, inner.y + row, inner.width, 1);
            frame.render_widget(Paragraph::new(label).style(style), area);
        }
    }
    if !app.reader_mouse_links.active {
        app.reader_mouse_links = crate::ui::ReaderMouseLinks::default();
    }
    toasts::draw_toasts(frame, app);
    if let Some(view) = &app.scheduled_view {
        let theme = app.theme();
        let area = centered_rect(frame.area(), 100, 70);
        let inner = popup_inner(frame, theme, area, " Scheduled email ", theme.accent());
        let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(3)]).split(inner);
        let height = usize::from(chunks[0].height);
        let start = view.selected.saturating_sub(height.saturating_sub(1));
        let rows = view.rows.iter().enumerate().skip(start).take(height).map(|(index, row)| {
            ListItem::new(truncate_display_width(&row.label, usize::from(chunks[0].width)))
                .style(if index == view.selected { theme.selected() } else { theme.text() })
        }).collect::<Vec<_>>();
        frame.render_widget(List::new(rows), chunks[0]);
        let footer = if view.confirm { "Discard this scheduled email? y: confirm • n: keep" }
            else { "↑/↓ select • d cancel and discard • r refresh • Esc close" };
        frame.render_widget(Paragraph::new(format!("{footer}\n{}", app.status.text))
            .style(theme.muted()), chunks[1]);
    }
    if let Some(view) = &app.global_view {
        let theme = app.theme();
        let area = centered_rect(frame.area(), 112, 85);
        let inner = popup_inner(frame, theme, area,
            if view.inbox_only { " Unified Inbox (cached) " } else { " Global search (cached) " },
            theme.accent());
        let chunks = Layout::vertical([Constraint::Length(2), Constraint::Min(1), Constraint::Length(1)])
            .split(inner);
        frame.render_widget(Paragraph::new(format!("/ {}\n{} loaded matches (max 1000)", view.query, view.rows.len()))
            .style(theme.text()), chunks[0]);
        let height = usize::from(chunks[1].height.saturating_sub(1));
        let start = view.selected.saturating_sub(height.saturating_sub(1));
        let rows = view.rows.iter().enumerate().skip(start).take(height).map(|(index, hit)| {
            let message = &hit.summary;
            let sender = if message.from_name.is_empty() { &message.from_address } else { &message.from_name };
            Row::new(vec![Cell::from(sender.as_str()), Cell::from(message.subject.as_str()),
                Cell::from(message.date_label.as_ref()), Cell::from(app.global_hit_origin(hit))])
                .style(browser_row_style(theme, app.visual_selection_style, false, false, index == view.selected, message.unread()))
        });
        frame.render_widget(Table::new(rows, [
            Constraint::Percentage(24), Constraint::Percentage(41),
            Constraint::Percentage(15), Constraint::Percentage(20),
        ]).column_spacing(1).header(Row::new(["Sender", "Subject", "Date", "Account / mailbox"]).style(theme.muted())), chunks[1]);
        frame.render_widget(Paragraph::new("Type to filter • ↑/↓ select • Enter open • Ctrl-r refresh • Esc")
            .style(theme.muted()), chunks[2]);
    }
    if let Some(input) = &app.mailbox_edit_input {
        let theme = app.theme();
        let selected = app.account().and_then(|a| a.selected_mailbox())
            .map_or("none", |folder| folder.name.as_str());
        let area = centered_rect(frame.area(), 76, 42);
        let inner = popup_inner(frame, theme, area, " Edit mailboxes ", theme.accent());
        frame.render_widget(Paragraph::new(format!(
            "Selected mailbox: {selected}\n\ncreate NAME   •   rename NEW_NAME\ndelete EXACT_CURRENT_NAME (empty folders only)\n\n{input}\n\nEnter: submit • Esc: cancel\n{}",
            app.status.text
        )).style(theme.text()).wrap(Wrap { trim: false }), inner);
    }
    if app.schedule_input.is_some() {
        schedule::draw_schedule(frame, app);
    }

}

fn draw_tabs(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let theme = app.theme().clone();
    let mut spans = Vec::new();
    for (index, account) in app.accounts.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        let style = if index == app.account_index {
            theme.selected()
        } else {
            theme.muted()
        };
        spans.push(Span::styled(format!(" {} ", account.name), style));
    }
    // Only show the amber hazard icon while at least one notice is active.
    // Acknowledging it does not resolve uncertain mailbox or Outbox work.
    if let Some(label) = app.warning_banner_label() {
        spans.push(Span::styled(
            label,
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(theme.text()), area);
}

fn draw_main(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let Some(_account) = app.account() else {
        frame.render_widget(
            Paragraph::new("Welcome to jerc. Add an account with Alt-a.").style(app.theme().text()),
            area,
        );
        return;
    };

    // A browser without a split previews the next fullscreen opening. The
    // split renderer overrides this hint with its exact pane width.
    app.remember_reader_html_width(usize::from(area.width).saturating_sub(5));
    if app.message_open {
        draw_message(frame, app, area);
        return;
    }

    match (app.sidebar_visible, app.preview_split) {
        (true, false) => {
            let mailbox_width = super::mailbox_column_width(area.width, app.mailbox_width_percent);
            let columns = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(mailbox_width), Constraint::Min(1)])
                .split(area);
            draw_mailboxes(frame, app, columns[0]);
            draw_messages(frame, app, columns[1]);
        }
        (false, false) => draw_messages(frame, app, area),
        (true, true) => {
            let mailbox_width = super::mailbox_column_width(area.width, app.mailbox_width_percent);
            let columns = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(mailbox_width), Constraint::Min(1)])
                .split(area);
            let right = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Min(1),
                    Constraint::Length(super::preview_column_width(
                        columns[1].width,
                        app.preview_width_percent,
                    )),
                ])
                .split(columns[1]);
            draw_mailboxes(frame, app, columns[0]);
            draw_messages(frame, app, right[0]);
            draw_message(frame, app, right[1]);
        }
        (false, true) => {
            let columns = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Min(1),
                    Constraint::Length(super::preview_column_width(
                        area.width,
                        app.preview_width_percent,
                    )),
                ])
                .split(area);
            draw_messages(frame, app, columns[0]);
            draw_message(frame, app, columns[1]);
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod attachment_preview_tests;
