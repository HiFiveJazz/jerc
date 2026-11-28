use super::*;
use crate::app::{PatchDialog, Stage};

/// Size by content in terminal cells, never by a percentage of the viewport.
fn patch_popup(viewport: Rect, width: u16, rows: u16) -> Rect {
    let width = width.min(viewport.width);
    let height = rows.saturating_add(2).min(viewport.height);
    Rect::new(
        viewport.x + viewport.width.saturating_sub(width) / 2,
        viewport.y + viewport.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn safe_text(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

pub(super) fn draw_patch_dialog(frame: &mut Frame<'_>, app: &App) {
    let Some(dialog) = app.patch_dialog.as_deref() else {
        return;
    };
    match dialog.stage {
        Stage::Select => draw_patch_action_picker(frame, app.theme(), dialog.action_index),
        Stage::Confirm => draw_patch_confirm(frame, app.theme(), dialog),
        Stage::NameBranch => draw_branch_name(frame, app.theme(), dialog),
        Stage::Finished => draw_patch_completion(frame, app.theme(), dialog),
        Stage::Preview => draw_patch_preview(frame, app.theme(), dialog),
        Stage::Conflict => draw_patch_conflict(frame, app.theme(), dialog),
        Stage::ConflictDetails => {
            if let Some(stop) = &dialog.stop {
                let lines = stop
                    .detail
                    .lines()
                    .map(|line| {
                        Line::styled(safe_text(line), theme_for_diagnostic(app.theme(), line))
                    })
                    .collect();
                draw_content_dialog(
                    frame,
                    app.theme(),
                    " Git diagnostics ",
                    lines,
                    "",
                    dialog.scroll,
                );
            }
        }
        Stage::ConfirmQuit => draw_confirm_quit(frame, app.theme()),
        _ => draw_patch_text_dialog(frame, app),
    }
}

fn draw_patch_action_picker(frame: &mut Frame<'_>, theme: &Theme, selected: usize) {
    let area = patch_popup(frame.area(), 36, 2);
    let inner = popup_inner(frame, theme, area, " Patch actions ", theme.accent());
    let options = ["Apply selected patch", "Apply numbered patch series"];
    let selected = selected.min(options.len() - 1);
    let window = centered_list_window(selected, options.len(), usize::from(inner.height));
    for (row, index) in window.enumerate() {
        let active = index == selected;
        let style = if active {
            theme.current_line().add_modifier(Modifier::BOLD)
        } else {
            theme.text()
        };
        let marker = if active { "▸ " } else { "  " };
        let label =
            truncate_display_width(options[index], usize::from(inner.width.saturating_sub(2)));
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(marker, theme.accent()),
                Span::styled(label, style),
            ]))
            .style(style),
            Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
        );
    }
}

fn field(label: &'static str, value: &str, style: Style, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(label, theme.accent()),
        Span::styled(safe_text(value), style),
    ])
}

fn draw_patch_confirm(frame: &mut Frame<'_>, theme: &Theme, dialog: &PatchDialog) {
    let mut lines = Vec::new();
    if let Some(repo) = &dialog.repository {
        lines.push(field(
            " Repository  ",
            &repo.root.display().to_string(),
            theme.text(),
            theme,
        ));
        lines.push(field(
            " Branch      ",
            &repo.branch,
            Style::default()
                .fg(theme.visual)
                .add_modifier(Modifier::BOLD),
            theme,
        ));
        lines.push(field(
            " HEAD        ",
            &repo.head.chars().take(12).collect::<String>(),
            theme.muted(),
            theme,
        ));
        lines.push(field(" Tree        ", "Clean", theme.unread(), theme));
    }
    lines.push(Line::from(vec![
        Span::styled(
            if dialog.three_way { " [x] " } else { " [ ] " },
            if dialog.three_way {
                theme.unread()
            } else {
                theme.muted()
            },
        ),
        Span::styled("Three-way merge [t]", theme.text()),
    ]));
    let width = frame.area().width.min(96);
    let stacked = width < 56;
    let button_rows = if stacked { 3 } else { 2 };
    let area = patch_popup(
        frame.area(),
        width,
        u16::try_from(lines.len() + 1 + dialog.selected.len())
            .unwrap_or(u16::MAX)
            .saturating_add(button_rows),
    );
    let inner = popup_inner(frame, theme, area, " Confirm git am ", theme.accent());
    let footer_height = button_rows.min(inner.height.saturating_sub(1));
    let body_height = inner.height.saturating_sub(footer_height);
    // Keep at least one patch visible even in a very short terminal. Metadata
    // is shortened before the list or action buttons disappear.
    let header_height = (lines.len() as u16).min(body_height.saturating_sub(2));
    let header = Rect::new(inner.x, inner.y, inner.width, header_height);
    frame.render_widget(Paragraph::new(lines), header);
    let list_y = header.bottom();
    let list_height = body_height.saturating_sub(header_height);
    if list_height > 1 {
        let count = format!(
            " Patches · {}/{}",
            dialog
                .patch_index
                .saturating_add(1)
                .min(dialog.selected.len()),
            dialog.selected.len()
        );
        frame.render_widget(
            Paragraph::new(count).style(theme.accent().add_modifier(Modifier::BOLD)),
            Rect::new(inner.x, list_y, inner.width, 1),
        );
    }
    let label_rows = if list_height > 1 { 1 } else { 0 };
    draw_patch_rows(
        frame,
        theme,
        Rect::new(
            inner.x,
            list_y + label_rows,
            inner.width,
            list_height.saturating_sub(label_rows),
        ),
        &dialog.selected,
        dialog.patch_index,
    );
    let footer = Rect::new(inner.x, inner.y + body_height, inner.width, footer_height);
    if !stacked && footer.height >= 2 {
        draw_action_buttons(
            frame,
            theme,
            footer,
            setup_button_style(theme),
            setup_button_style(theme),
            (" [a]pply to current branch ", " create [n]ew branch "),
        );
    } else if footer.height >= 2 {
        let start = footer.bottom() - 2;
        for (index, label) in ["[a]pply to current branch", "create [n]ew branch"]
            .into_iter()
            .enumerate()
        {
            frame.render_widget(
                Paragraph::new(truncate_display_width(label, usize::from(footer.width)))
                    .alignment(Alignment::Center)
                    .style(setup_button_style(theme)),
                Rect::new(footer.x, start + index as u16, footer.width, 1),
            );
        }
    } else if footer.height == 1 {
        frame.render_widget(
            Paragraph::new("[a] Apply · [n] Branch").style(theme.accent()),
            footer,
        );
    }
}

fn draw_patch_rows(
    frame: &mut Frame<'_>,
    theme: &Theme,
    area: Rect,
    patches: &[(crate::model::MessageId, String)],
    selected: usize,
) {
    if patches.is_empty() || area.width == 0 || area.height == 0 {
        return;
    }
    let selected = selected.min(patches.len() - 1);
    let digits = patches.len().to_string().len();
    let window = centered_list_window(selected, patches.len(), usize::from(area.height));
    for (row, index) in window.enumerate() {
        let active = index == selected;
        let number = if active {
            index + 1
        } else {
            index.abs_diff(selected)
        };
        let style = if active {
            theme.current_line().add_modifier(Modifier::BOLD)
        } else {
            theme.text()
        };
        let prefix = format!(" {number:>digits$} ");
        let label = truncate_display_width(
            &safe_text(&patches[index].1),
            usize::from(area.width).saturating_sub(prefix.len()),
        );
        let line = Line::from(vec![
            Span::styled(
                prefix,
                if active {
                    theme.accent().add_modifier(Modifier::BOLD)
                } else {
                    theme.muted()
                },
            ),
            Span::styled(label, style),
        ]);
        frame.render_widget(
            Paragraph::new(line).style(style),
            Rect::new(area.x, area.y + row as u16, area.width, 1),
        );
    }
}

fn draw_patch_preview(frame: &mut Frame<'_>, theme: &Theme, dialog: &PatchDialog) {
    let title = format!(
        " Patch {}/{} ",
        dialog.patch_index + 1,
        dialog.selected.len()
    );
    let lines = dialog
        .preview
        .lines()
        .map(|line| {
            let kind = if line.starts_with("diff --git ")
                || line.starts_with("index ")
                || line.starts_with("--- ")
                || line.starts_with("+++ ")
            {
                Some(PatchLineKind::Meta)
            } else if line.starts_with("@@ ") {
                Some(PatchLineKind::Hunk)
            } else if line.starts_with('+') {
                Some(PatchLineKind::Add)
            } else if line.starts_with('-') {
                Some(PatchLineKind::Remove)
            } else {
                None
            };
            Line::styled(
                safe_text(&line.replace('\t', "    ")),
                kind.map_or_else(|| theme.text(), |kind| diff_line_style(kind, theme)),
            )
        })
        .collect();
    draw_content_dialog(frame, theme, &title, lines, "", dialog.scroll);
}

fn theme_for_diagnostic(theme: &Theme, line: &str) -> Style {
    if line.starts_with("error:") || line.starts_with("fatal:") {
        theme.error()
    } else if line.starts_with("hint:") {
        theme.muted()
    } else {
        theme.text()
    }
}

fn draw_patch_conflict(frame: &mut Frame<'_>, theme: &Theme, dialog: &PatchDialog) {
    let Some(stop) = &dialog.stop else {
        return;
    };
    let mut lines = Vec::new();
    if let Some(repo) = &dialog.repository {
        lines.push(field(
            " Repository  ",
            &repo.root.display().to_string(),
            theme.text(),
            theme,
        ));
    }
    lines.push(field(
        " Branch      ",
        &stop.branch,
        Style::default()
            .fg(theme.visual)
            .add_modifier(Modifier::BOLD),
        theme,
    ));
    if let (Some(next), Some(total)) = (stop.next, stop.total) {
        lines.push(field(
            " Stopped at  ",
            &format!(
                "{next}/{total} · {} remaining (including current)",
                total.saturating_sub(next).saturating_add(1)
            ),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
            theme,
        ));
    }
    if !stop.subject.is_empty() {
        lines.push(field(" Patch       ", &stop.subject, theme.text(), theme));
    }
    lines.push(Line::default());
    lines.push(Line::styled(safe_text(&stop.reason), theme.error()));
    if !stop.unmerged.is_empty() {
        lines.push(field(
            " Unmerged    ",
            &stop.unmerged.len().to_string(),
            theme.error(),
            theme,
        ));
        lines.extend(
            stop.unmerged
                .iter()
                .map(|path| field("   ", path, theme.text(), theme)),
        );
        lines.push(Line::styled(
            "Resolve and stage these files before continuing.",
            theme.muted(),
        ));
    } else {
        lines.push(Line::styled(
            "No unmerged paths reported. Open Git diagnostics for details.",
            theme.muted(),
        ));
    }
    let width = frame.area().width.min(90);
    let stacked = width < 56;
    let actions = 5;
    let area = patch_popup(
        frame.area(),
        width,
        content_rows(&lines, width.saturating_sub(2)).saturating_add(actions),
    );
    let inner = popup_inner(frame, theme, area, " git am stopped ", theme.error());
    let footer_height = actions.min(inner.height.saturating_sub(1));
    let body = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(footer_height),
    );
    render_scrolled(frame, lines, body, dialog.scroll);
    let footer = Rect::new(inner.x, body.bottom(), inner.width, footer_height);
    if !stacked && footer.height >= 5 {
        frame.render_widget(
            Paragraph::new("[d] Git diagnostics")
                .alignment(Alignment::Center)
                .style(theme.accent()),
            Rect::new(footer.x, footer.y, footer.width, 1),
        );
        draw_action_buttons(
            frame,
            theme,
            Rect::new(footer.x, footer.y + 1, footer.width, 2),
            setup_button_style(theme),
            theme.current_line(),
            (" [c] Continue ", " [s] Skip patch "),
        );
        draw_action_buttons(
            frame,
            theme,
            Rect::new(footer.x, footer.y + 3, footer.width, 2),
            theme.current_line(),
            destructive_button_style(theme),
            (" [S] Stop remaining ", " [A] Abort series "),
        );
    } else {
        let labels = [
            "[d] Git diagnostics",
            "[c] Continue",
            "[s] Skip patch",
            "[S] Stop remaining",
            "[A] Abort series",
        ];
        for (row, label) in labels.iter().take(usize::from(footer.height)).enumerate() {
            frame.render_widget(
                Paragraph::new(truncate_display_width(label, usize::from(footer.width)))
                    .alignment(Alignment::Center)
                    .style(if row == 4 {
                        destructive_button_style(theme)
                    } else {
                        theme.accent()
                    }),
                Rect::new(footer.x, footer.y + row as u16, footer.width, 1),
            );
        }
    }
}

fn confirm_quit_lines(theme: &Theme) -> Vec<Line<'static>> {
    vec![
        Line::styled(
            "Keep commits already applied and stop the remaining series?",
            theme.text(),
        ),
        Line::styled(
            "Unresolved changes in the index and working tree will remain.",
            Style::default().fg(theme.warning),
        ),
    ]
}

pub(super) fn patch_quit_area(viewport: Rect, theme: &Theme) -> Rect {
    let width = viewport.width.min(66);
    patch_popup(
        viewport,
        width,
        content_rows(&confirm_quit_lines(theme), width.saturating_sub(2)).saturating_add(2),
    )
}

fn draw_confirm_quit(frame: &mut Frame<'_>, theme: &Theme) {
    let lines = confirm_quit_lines(theme);
    let area = patch_quit_area(frame.area(), theme);
    let inner = popup_inner(
        frame,
        theme,
        area,
        " Stop remaining patches ",
        theme.error(),
    );
    let footer_height = inner.height.min(2);
    let body = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(footer_height),
    );
    render_scrolled(frame, lines, body, 0);
    draw_confirmation_buttons(
        frame,
        theme,
        Rect::new(inner.x, body.bottom(), inner.width, footer_height),
        destructive_button_style(theme),
        theme.current_line(),
    );
}

fn draw_branch_name(frame: &mut Frame<'_>, theme: &Theme, dialog: &PatchDialog) {
    let area = patch_popup(frame.area(), 58, 3);
    let inner = popup_inner(frame, theme, area, " Create branch ", theme.accent());
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let name = dialog.branch_name.as_deref().unwrap_or_default();
    // Keep the insertion end visible even when the name exceeds the input width.
    let available = usize::from(inner.width.saturating_sub(2));
    let mut tail = String::new();
    for ch in name.chars().rev() {
        let next = format!("{ch}{tail}");
        if UnicodeWidthStr::width(next.as_str()) > available {
            break;
        }
        tail = next;
    }
    frame.render_widget(
        Paragraph::new(format!(" {}▏", safe_text(&tail))).style(theme.current_line()),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if inner.height >= 2 {
        frame.render_widget(
            Paragraph::new(" Create & apply [Enter] ")
                .alignment(Alignment::Center)
                .style(setup_button_style(theme)),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
    }
}

fn draw_patch_completion(frame: &mut Frame<'_>, theme: &Theme, dialog: &PatchDialog) {
    let Some(receipt) = &dialog.completion else {
        return;
    };
    let mut lines = vec![
        field(
            " Repository  ",
            &receipt.root.display().to_string(),
            theme.text(),
            theme,
        ),
        field(
            " Branch      ",
            receipt.branch.as_deref().unwrap_or("Unavailable"),
            Style::default()
                .fg(theme.visual)
                .add_modifier(Modifier::BOLD),
            theme,
        ),
        field(
            " HEAD        ",
            &receipt
                .head
                .as_deref()
                .map(|head| head.chars().take(12).collect::<String>())
                .unwrap_or_else(|| "Unavailable".into()),
            theme.muted(),
            theme,
        ),
    ];
    let title = if receipt.quit {
        lines.push(Line::styled(
            " Remaining patches discarded; applied commits retained.",
            theme.unread(),
        ));
        lines.push(Line::styled(
            " Unresolved index or working-tree changes may remain.",
            Style::default().fg(theme.warning),
        ));
        " git am stopped "
    } else if receipt.aborted {
        lines.push(Line::styled(
            " Patch application aborted; branch retained.",
            Style::default().fg(theme.warning),
        ));
        " git am aborted "
    } else {
        let label = if receipt.resumed {
            " Commits created by this action  "
        } else {
            " Commits created  "
        };
        if let Some(commits) = &receipt.commits {
            lines.push(field(
                label,
                &commits.len().to_string(),
                theme.unread(),
                theme,
            ));
            for commit in commits {
                let (hash, subject) = commit.split_once(' ').unwrap_or((commit.as_str(), ""));
                lines.push(Line::from(vec![
                    Span::styled("  ", theme.text()),
                    Span::styled(safe_text(hash), theme.accent()),
                    Span::styled(format!("  {}", safe_text(subject)), theme.text()),
                ]));
            }
        } else {
            lines.push(Line::styled(
                " Git succeeded; commit details unavailable.",
                theme.muted(),
            ));
        }
        " git am completed "
    };
    draw_content_dialog(frame, theme, title, lines, "", dialog.scroll);
}

fn content_rows(lines: &[Line<'_>], width: u16) -> u16 {
    let count = Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(width.max(1));
    u16::try_from(count).unwrap_or(u16::MAX).max(1)
}

fn render_scrolled(frame: &mut Frame<'_>, lines: Vec<Line<'_>>, area: Rect, scroll: u16) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    // Clamp scrolling to content so repeated PageDown cannot blank the popup.
    let max_scroll = content_rows(&lines, area.width).saturating_sub(area.height);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll.min(max_scroll), 0)),
        area,
    );
}

fn draw_content_dialog(
    frame: &mut Frame<'_>,
    theme: &Theme,
    title: &str,
    lines: Vec<Line<'_>>,
    footer: &str,
    scroll: u16,
) {
    let wanted = lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .max(UnicodeWidthStr::width(title))
        .max(UnicodeWidthStr::width(footer));
    let width = u16::try_from(wanted.saturating_add(2))
        .unwrap_or(u16::MAX)
        .min(86)
        .min(frame.area().width);
    let footer_rows = if footer.is_empty() { 0 } else { 1 };
    let area = patch_popup(
        frame.area(),
        width,
        content_rows(&lines, width.saturating_sub(2)).saturating_add(footer_rows),
    );
    let inner = popup_inner(frame, theme, area, title, theme.accent());
    let body = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(footer_rows),
    );
    render_scrolled(frame, lines, body, scroll);
    if footer_rows > 0 && inner.height > 0 {
        frame.render_widget(
            Paragraph::new(footer).style(theme.accent()),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
    }
}

fn draw_patch_text_dialog(frame: &mut Frame<'_>, app: &App) {
    let Some((title, lines, footer, scroll)) = app.patch_dialog_text() else {
        return;
    };
    let theme = app.theme();
    let lines = lines
        .into_iter()
        .map(|line| Line::styled(safe_text(&line), theme.text()))
        .collect();
    draw_content_dialog(frame, theme, &format!(" {title} "), lines, footer, scroll);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn patch_actions_are_visible_on_small_terminals() {
        let theme = crate::theme::load_themes().into_iter().next().unwrap();
        for (width, height) in [(40, 8), (24, 4), (40, 3)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| draw_patch_action_picker(frame, &theme, 1))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let text = (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|pos| buffer[pos].symbol())
                .collect::<String>();
            assert!(
                text.contains("Apply numbered"),
                "missing selected option at {width}x{height}"
            );
            assert!(!text.contains("Choose what"));
        }
    }

    #[test]
    fn long_patch_series_keeps_selected_row_visible() {
        let theme = crate::theme::load_themes().into_iter().next().unwrap();
        let patches = (1..=35)
            .map(|i| {
                (
                    crate::model::MessageId(i.to_string()),
                    format!("patch-{i:02}"),
                )
            })
            .collect::<Vec<_>>();
        let mut terminal = Terminal::new(TestBackend::new(40, 5)).unwrap();
        terminal
            .draw(|frame| draw_patch_rows(frame, &theme, Rect::new(0, 0, 40, 5), &patches, 34))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = (0..5)
            .flat_map(|y| (0..40).map(move |x| (x, y)))
            .map(|pos| buffer[pos].symbol())
            .collect::<String>();
        assert!(text.contains("35 patch-35"));
        assert!(text.contains("1 patch-34"));
        assert!(!text.contains("patch-01"));
    }

    #[test]
    fn patch_popup_is_content_sized() {
        assert_eq!(patch_popup(Rect::new(0, 0, 160, 50), 36, 2).height, 4);
        assert_eq!(
            patch_popup(Rect::new(0, 0, 20, 3), 36, 2),
            Rect::new(0, 0, 20, 3)
        );
    }
}
