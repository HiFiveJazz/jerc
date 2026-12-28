//! Setup rendering.

use super::*;

/// Two-step account setup: identity first, discovered and editable settings
/// second. Each selected row paints its entire rectangle, not just the text.
pub(super) fn draw_setup_wizard(frame: &mut Frame<'_>, app: &App) {
    use crate::setup::{
        AUTH_METHOD, CLIENT_ID, EMAIL, GOOGLE_SECRET, IMAP_SECURITY, NAME, PASSWORD, PROVIDER,
        SMTP_AUTH, SMTP_SECURITY, SetupDisplayRow, SetupStep,
    };

    let Some(wizard) = app.setup.as_ref() else {
        return;
    };
    let theme = app.theme().clone();
    let bounds = frame.area();
    let (width, height) = wizard.popup_size(bounds.width, bounds.height);
    let popup = Rect::new(
        bounds.x + bounds.width.saturating_sub(width) / 2,
        bounds.y + bounds.height.saturating_sub(height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, popup);
    let oauth_stages = [
        "Add Email",
        "Review and Connect",
        "Browser Sign-In",
        "Confirmation",
    ];
    let password_stages = ["Add Email", "Review and Connect", "Confirmation"];
    let stages: &[&str] = if wizard.uses_oauth() {
        &oauth_stages
    } else {
        &password_stages
    };
    let active = if !wizard.uses_oauth() && wizard.saved {
        2
    } else {
        wizard.progress_stage()
    };
    let mut progress = Vec::new();
    for (i, stage) in stages.iter().enumerate() {
        if i != 0 {
            progress.push(Span::styled("  →  ", theme.muted()));
        }
        let style = if i == active {
            theme.accent()
        } else {
            theme.muted()
        };
        progress.push(Span::styled(*stage, style));
    }
    let full_title_width = stages.iter().map(|stage| stage.chars().count()).sum::<usize>() + (stages.len() - 1) * 5;
    if full_title_width > usize::from(popup.width.saturating_sub(2)) {
        progress = vec![Span::styled(stages[active.min(stages.len() - 1)], theme.accent())];
    }
    // A single border title avoids the two titles overlapping at smaller widths.
    let block = Block::default()
        .title(Line::from(progress).centered())
        .borders(Borders::ALL)
        .border_type(theme.border_type)
        .border_style(theme.accent());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height < 4 || inner.width < 10 {
        return;
    }
    let content = inner;
    if wizard.saved {
        let compact = content.width < 48 || content.height < 9;
        let saved_regions = Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)]).split(content);
        let mut lines = vec![Line::styled(
            if content.width >= 28 { "✓ Account saved successfully" } else { "✓ Account saved" },
            setup_success_style(),
        )];
        if !compact { lines.push(Line::raw("")); }
        if compact {
            lines.push(Line::styled(wizard.fields[NAME].clone(), theme.text()));
            lines.push(Line::styled(wizard.fields[EMAIL].clone(), theme.text()));
        } else {
            lines.push(Line::styled(format!("{}  ·  {}", wizard.fields[NAME], wizard.fields[EMAIL]), theme.text()));
        }
        if wizard.error {
            lines.insert(1, Line::styled(wizard.message.as_str(), theme.error()));
        }
        // The confirmation's success banner already conveys that the account
        // was saved. Avoid repeating an additional "Account saved" message.
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }),
            saved_regions[0],
        );
        let button_area = Rect::new(
            saved_regions[1].x + saved_regions[1].width.saturating_sub(26) / 2,
            saved_regions[1].y,
            26.min(saved_regions[1].width),
            1,
        );
        frame.render_widget(
            Paragraph::new(if button_area.width >= 20 { "Open Account (Enter)" } else { "Open (Enter)" })
                .alignment(Alignment::Center)
                .style(setup_button_style(&theme)),
            button_area,
        );
        return;
    }
    if wizard.step == SetupStep::Authenticating {
        // Browser sign-in works for Google, Microsoft, and custom providers.
        let provider = wizard.oauth_sign_in_label();
        let lines = vec![
            Line::styled(format!("Sign in with {provider}"), theme.accent()),
            Line::raw(""),
            Line::styled(wizard.fields[EMAIL].clone(), theme.text()),
            Line::raw(""),
            Line::styled(
                format!("{}  Complete sign-in in your browser…", wizard.spinner()),
                theme.text(),
            ),
            Line::raw(""),
            Line::styled(
                "Esc to cancel.",
                theme.muted(),
            ),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), content);
        return;
    }

    if content.height < 5 { return; }
    let identity_step = wizard.step == SetupStep::Identity;
    let header_height = wizard.header_rows_for_width(content.width);
    let regions = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Min(1),
            Constraint::Length(3),
        ])
        .split(content);

    if identity_step {
        if header_height > 0 { frame.render_widget(
            Paragraph::new(Line::styled(
                "Enter your account name and email address.",
                theme.muted(),
            )),
            regions[0],
        ); }
    } else {
        let found = if wizard.source.is_some() {
            "Account settings found"
        } else {
            "Manual account settings"
        };
        let found_style = if wizard.source.is_some() {
            setup_success_style()
        } else {
            theme.accent()
        };
        // Render as a full-width success strip, not merely green text.
        frame.render_widget(
            Paragraph::new(format!(" ✓ {found} ")).style(found_style),
            Rect::new(regions[0].x, regions[0].y, regions[0].width, 1),
        );
        frame.render_widget(
            Paragraph::new(Line::styled(
                format!("{}  ·  {}", wizard.fields[NAME], wizard.fields[EMAIL]),
                theme.text(),
            )),
            Rect::new(regions[0].x, regions[0].y + 1, regions[0].width, 1),
        );
    }

    let narrow = content.width < 48;
    let display_rows = wizard.display_rows_for_width(content.width);
    let list_height = usize::from(regions[1].height);
    let selected_pos = display_rows
        .iter()
        .position(|row| matches!(row, SetupDisplayRow::Field(index) if *index == wizard.selected))
        .unwrap_or(0);
    let first = selected_pos
        .saturating_sub(list_height.saturating_sub(1))
        .min(display_rows.len().saturating_sub(list_height));
    for (row, entry) in display_rows
        .iter()
        .skip(first)
        .take(list_height)
        .enumerate()
    {
        let row_area = Rect::new(regions[1].x, regions[1].y + row as u16, regions[1].width, 1);
        let width = usize::from(row_area.width);
        match entry {
            SetupDisplayRow::BoxTop(title) => {
                let (left, right) = match theme.border_type {
                    ratatui::widgets::BorderType::Rounded => ('╭', '╮'),
                    _ => ('┌', '┐'),
                };
                let start = format!("{left}─ {title} ");
                let line = format!(
                    "{}{}{right}",
                    start,
                    "─".repeat(width.saturating_sub(start.chars().count() + 1))
                );
                frame.render_widget(Paragraph::new(Line::styled(line, theme.border())), row_area);
            }
            SetupDisplayRow::BoxBottom => {
                let (left, right) = match theme.border_type {
                    ratatui::widgets::BorderType::Rounded => ('╰', '╯'),
                    _ => ('└', '┘'),
                };
                let line = format!("{left}{}{right}", "─".repeat(width.saturating_sub(2)));
                frame.render_widget(Paragraph::new(Line::styled(line, theme.border())), row_area);
            }
            SetupDisplayRow::FieldLabel(index) => {
                let label = setup_field_label(wizard, *index);
                let selected = *index == wizard.selected;
                let style = if selected { theme.current_line() } else { theme.text() };
                frame.render_widget(Paragraph::new(format!("{} {label}:",
                    if selected { "›" } else { " " })).style(style), row_area);
            }
            SetupDisplayRow::Field(index) => {
                let selected = *index == wizard.selected;
                let style = if selected {
                    theme.current_line()
                } else {
                    theme.text()
                };
                // Paint full cell width, not just as many columns as the label.
                frame.render_widget(Block::default().style(style), row_area);
                let label = setup_field_label(wizard, *index);
                if identity_step && wizard.fields[*index].is_empty() {
                    // Examples are visual placeholders, never persisted values.
                    // Keep them dim even when the selection paints the row.
                    let example = if *index == NAME {
                        "e.g. Personal"
                    } else {
                        "name@example.com"
                    };
                    let prefix = if narrow { "  ".to_owned() } else { format!(" {} {label:<20} ", if selected { "›" } else { " " }) };
                    let caret = if selected { "▏" } else { "" };
                    let available =
                        width.saturating_sub(prefix.chars().count() + caret.chars().count());
                    let placeholder = example.chars().take(available).collect::<String>();
                    let placeholder_style = if selected {
                        Style::default().fg(theme.muted).bg(theme.popup_bg)
                    } else {
                        Style::default().fg(theme.muted)
                    };
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled(prefix, style),
                            Span::styled(caret, style),
                            Span::styled(placeholder, placeholder_style),
                        ])),
                        row_area,
                    );
                    continue;
                }
                let value = wizard.fields[*index].as_str();
                let publisher_configured = (*index == CLIENT_ID
                    && value.is_empty()
                    && crate::oauth::embedded_client_id(wizard.provider_hint()).is_some())
                    || (*index == GOOGLE_SECRET
                        && value.is_empty()
                        && crate::oauth::embedded_google_client_secret().is_some());
                let value = if publisher_configured {
                    "(publisher-configured)"
                } else if value.is_empty() {
                    "(enter value)"
                } else {
                    value
                };
                let value = if *index == PASSWORD && !wizard.fields[*index].is_empty() {
                    "•".repeat(wizard.fields[*index].chars().count().min(20))
                } else if *index == GOOGLE_SECRET && !wizard.fields[*index].is_empty() {
                    "(configured)".to_owned()
                } else {
                    value.to_owned()
                };
                let value = if matches!(
                    *index,
                    PROVIDER | AUTH_METHOD | SMTP_SECURITY | IMAP_SECURITY | SMTP_AUTH
                ) {
                    format!("◀ {value} ▶")
                } else if selected && !wizard.authenticating && !wizard.saved {
                    format!("{value}▏")
                } else {
                    value
                };
                if narrow {
                    // Keep the end/caret visible when editing a long value.
                    let available = width.saturating_sub(2);
                    let mut visible = value;
                    if selected && visible.chars().count() > available {
                        visible = visible.chars().skip(visible.chars().count() - available).collect();
                    }
                    frame.render_widget(Paragraph::new(format!("  {visible}")).style(style), row_area);
                    continue;
                }
                let boxed = !identity_step;
                let maximum = width.saturating_sub(if boxed { 28 } else { 24 });
                let visible = value.chars().take(maximum).collect::<String>();
                let body = format!(
                    " {} {label:<20} {visible}",
                    if selected { "›" } else { " " }
                );
                let content_width = width.saturating_sub(if boxed { 2 } else { 0 });
                let mut text = body.chars().take(content_width).collect::<String>();
                text.push_str(&" ".repeat(content_width.saturating_sub(text.chars().count())));
                if boxed && width >= 2 {
                    // Keep vertical borders the same muted color as the top
                    // and bottom, even on a selected row. The row background
                    // is still painted across the entire width.
                    let border_style = if selected {
                        theme.border().bg(theme.popup_bg)
                    } else {
                        theme.border()
                    };
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled("│", border_style),
                            Span::styled(text, style),
                            Span::styled("│", border_style),
                        ])),
                        row_area,
                    );
                } else {
                    frame.render_widget(Paragraph::new(Line::styled(text, style)), row_area);
                }
            }
        }
    }

    // No repeated instructions or keybinding cheat sheet in the wizard.
    // Discovery and authentication failures remain visible and actionable.
    if wizard.error
        || wizard.discovering
        || wizard.mixed_auth
        || (!identity_step && !wizard.message.is_empty())
    {
        let status = if wizard.discovering {
            format!("{} Looking up secure email settings…", wizard.spinner())
        } else {
            wizard.message.clone()
        };
        let status_style = if wizard.error {
            theme.error()
        } else {
            theme.muted()
        };
        frame.render_widget(
            Paragraph::new(status).style(status_style),
            Rect::new(regions[2].x, regions[2].y, regions[2].width, 1),
        );
    }
    let action = if identity_step {
        "Continue (Enter)"
    } else if wizard.authenticated || !wizard.uses_oauth() {
        "Save and open account"
    } else if wizard.login_failed {
        "Retry sign-in"
    } else {
        "Browser Sign-In (Enter)"
    };
    let action = if action.chars().count() > usize::from(regions[2].width) { "Continue (Enter)" } else { action };
    if !wizard.authenticating && !wizard.discovering {
        let button_width = (action.chars().count() as u16)
            .saturating_add(6)
            .min(regions[2].width);
        frame.render_widget(
            Paragraph::new(format!("  {action}  "))
                .alignment(Alignment::Center)
                .style(setup_button_style(&theme)),
            Rect::new(
                regions[2].x + regions[2].width.saturating_sub(button_width) / 2,
                regions[2].y + 2,
                button_width,
                1,
            ),
        );
    }
}

fn setup_field_label(wizard: &crate::setup::SetupWizard, index: usize) -> &'static str {
    if wizard.is_graph() && index == crate::setup::IMAP_LOGIN {
        "Microsoft login"
    } else if wizard.is_jmap() {
        match index {
            crate::setup::IMAP_HOST => "JMAP HTTPS host",
            crate::setup::IMAP_PORT => "JMAP HTTPS port",
            crate::setup::IMAP_LOGIN => "JMAP username",
            _ => crate::setup::LABELS[index],
        }
    } else { crate::setup::LABELS[index] }
}

/// Consistent high-contrast success treatment without changing the theme's
/// accent, error, or currently selected row colors.
pub(super) fn setup_success_style() -> Style {
    Style::default()
        .fg(Color::Rgb(158, 236, 184))
        .bg(Color::Rgb(24, 69, 46))
        .add_modifier(Modifier::BOLD)
}

pub(super) fn setup_button_style(theme: &Theme) -> Style {
    Style::default()
        .fg(theme.popup_bg)
        .bg(theme.accent)
        .add_modifier(Modifier::BOLD)
}

pub(super) fn destructive_button_style(theme: &Theme) -> Style {
    Style::default()
        .fg(theme.selected_fg)
        .bg(theme.error)
        .add_modifier(Modifier::BOLD)
}

/// Review is deliberately distinct from the warning acknowledgment: only an
/// explicit, confirmed action can remove one durable uncertain operation.
pub(super) fn draw_manual_review(frame: &mut Frame<'_>, app: &App) {
    let theme = app.theme().clone();
    let area = centered_rect(frame.area(), 85, 60);
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(" Manual review: unresolved mailbox / Outbox work ")
        .borders(Borders::ALL)
        .border_type(theme.border_type)
        .border_style(Style::default().fg(theme.warning));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let details = app.manual_review_details();
    let footer = if app.manual_review_confirmation_open() {
        "CONFIRM: I checked the server. Remove ONLY this saved record?  y = resolve, n/Esc = cancel"
    } else {
        "j/k = select another  |  Enter/r = mark resolved  |  Esc/q = close"
    };
    frame.render_widget(
        Paragraph::new(format!("{details}\n\n{footer}\n\nResolving does not perform any network mutation or send. It cannot be undone in Jerc."))
            .style(theme.text())
            .wrap(Wrap { trim: false }),
        inner,
    );
}
