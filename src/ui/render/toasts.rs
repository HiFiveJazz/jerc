//! Non-modal, theme-aware alerts rendered in the top-right corner.
use super::*;

const MAX_TOAST_WIDTH: u16 = 56;
const MAX_BODY_ROWS: u16 = 8;

fn toast_width(area: Rect) -> u16 {
    ((u32::from(area.width) * 45 / 100) as u16)
        .clamp(28, MAX_TOAST_WIDTH)
        .min(area.width.saturating_sub(2))
}

fn toast_title(toast: &crate::app::ToastEntry) -> String {
    let level = if toast.is_error { "Error" } else { "Info" };
    if toast.repeats > 1 {
        format!(" {level} ×{} ", toast.repeats)
    } else {
        format!(" {level} ")
    }
}

pub(super) fn draw_toasts(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    let mut hits = Vec::new();
    // Do not obscure the history reader itself or an open context menu.
    if app.has_visible_toasts()
        && area.width >= 20
        && area.height >= 6
        && !(app.show_startup_warnings && app.notices.toast_history)
        && app.text_mouse_menu_view(area).is_none()
    {
        let width = toast_width(area);
        let x = area.right().saturating_sub(width + 1);
        let mut y = area.y.saturating_add(1);
        // Keep at least the lower half of the mailbox/reader unobstructed.
        let mut remaining = (area.height / 2).max(3).min(area.height - 2);
        for toast in app.visible_toasts() {
            if remaining < 3 {
                break;
            }
            let theme = app.theme();
            let color = if toast.is_error {
                theme.error
            } else {
                theme.accent
            };
            // Reset to the terminal's default background, not the theme's
            // opaque popup color. Clear still prevents mail text bleeding
            // through the toast on transparent terminal emulators.
            let border = Style::default().fg(color).bg(Color::Reset);
            let toast_style = theme.text().bg(Color::Reset);
            let title = toast_title(toast);
            let body_width = width.saturating_sub(4);
            let body = Paragraph::new(toast.text.as_str())
                .style(toast_style)
                .wrap(Wrap { trim: true });
            let lines = body.line_count(body_width.max(1)).max(1);
            let available = remaining.saturating_sub(2).min(MAX_BODY_ROWS);
            let clipped = lines > usize::from(available);
            let hint = clipped && available > 1;
            let body_rows = if hint {
                available.saturating_sub(1)
            } else {
                lines.min(usize::from(available)) as u16
            };
            let height = body_rows + if hint { 3 } else { 2 };
            let rect = Rect::new(x, y, width, height);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .title(Line::styled(title, border.add_modifier(Modifier::BOLD)))
                .borders(Borders::ALL)
                .border_type(theme.border_type)
                .border_style(border)
                .style(toast_style);
            frame.render_widget(block, rect);
            frame.render_widget(
                body,
                Rect::new(rect.x + 2, rect.y + 1, body_width, body_rows),
            );
            if hint {
                frame.render_widget(
                    Paragraph::new("… ! → Tab for details").style(theme.muted().bg(Color::Reset)),
                    Rect::new(rect.x + 2, rect.y + 1 + body_rows, body_width, 1),
                );
            }
            hits.push((rect, toast.id));
            let step = height.saturating_add(1);
            remaining = remaining.saturating_sub(step);
            y = y.saturating_add(step);
        }
    }
    app.set_toast_hits(hits);
}

#[cfg(test)]
mod tests;
