//! Compact Apple-style color picker with readable local names.
use super::*;
use crate::app::FLAG_PICKER_SHORTCUTS;
use crate::config::{FlagIconStyle, FlagPalette};
use crate::model::FlagColor;

const FLAG_ICON: &str = "\u{F023B}";
const FLAG_ICON_FALLBACK: &str = "\u{2691}";

// Letters match the picker shortcuts, including A for gray. Monochrome
// always uses letters so all seven identities remain distinguishable.
fn flag_icon(style: FlagIconStyle, palette: FlagPalette, color: Option<FlagColor>) -> &'static str {
    match (style, palette) {
        (FlagIconStyle::Letter, _) | (_, FlagPalette::Monochrome) => color.map_or("?", |color| {
            ["R", "O", "Y", "G", "B", "P", "A"][color as usize]
        }),
        (FlagIconStyle::Nerd, _) => FLAG_ICON,
        (FlagIconStyle::Unicode, _) => FLAG_ICON_FALLBACK,
    }
}

/// Keep unknown (reserved 111) colors visible without mislabeling them red.
pub(super) fn flag_icon_span(
    flags: MessageFlags,
    icon_style: FlagIconStyle,
    palette: FlagPalette,
    theme: &Theme,
) -> Option<Span<'static>> {
    flags.contains(MessageFlags::FLAGGED).then(|| {
        let color = flags.flag_color();
        Span::styled(
            flag_icon(icon_style, palette, color),
            color.map_or_else(
                || theme.muted(),
                |color| flag_color_style(color, palette, theme),
            ),
        )
    })
}

fn flag_color_style(color: FlagColor, palette: FlagPalette, theme: &Theme) -> Style {
    // Protocol order: red, orange, yellow, green, blue, purple, gray.
    // Accessibility presets vary hue and lightness, retaining approximate
    // original hues. They are display-only and tuned for dark backgrounds.
    let colors = match palette {
        FlagPalette::Default => [
            0xf7768e, 0xff8b3d, 0xf4d54f, 0x9ece6a, 0x7aa2f7, 0xbb9af7, 0xa0a0a0,
        ],
        FlagPalette::Protanopia => [
            0xd95c79, 0xe77b22, 0xfff4bb, 0x9ece6a, 0x4d8ee9, 0xe3b8ff, 0xa0a0a0,
        ],
        FlagPalette::Deuteranopia => [
            0xd95c79, 0xe77b22, 0xf4d54f, 0x69cb94, 0x4d8ee9, 0xbb9af7, 0xe1e1e1,
        ],
        FlagPalette::Tritanopia => [
            0xe75265, 0xffad55, 0xfff18a, 0x37a97f, 0x7ed6ff, 0xbb9af7, 0x818181,
        ],
        FlagPalette::Monochrome => {
            return Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD);
        }
    };
    let rgb: u32 = colors[color as usize];
    Style::default()
        .fg(Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
        .add_modifier(Modifier::BOLD)
}

fn picker_label(index: usize, label: &str) -> String {
    let key = FLAG_PICKER_SHORTCUTS[index];
    // Bracket the mnemonic within default labels. Custom names keep their
    // original spelling and get a prefix, even if the mnemonic is absent.
    let default = FlagColor::ALL
        .get(index)
        .map_or("Clear flag", |color| color.name());
    if label == default {
        let lower = default.to_ascii_lowercase();
        if let Some(pos) = lower.find(key) {
            return format!("{}[{key}]{}", &lower[..pos], &lower[pos + 1..]);
        }
    }
    format!("[{key}] {label}")
}

pub(super) fn draw_flag_picker(frame: &mut Frame<'_>, app: &App) {
    let Some(picker) = app.flag_picker.as_ref() else {
        return;
    };
    let theme = app.theme();
    let (area, first) = crate::ui::flag_picker_region(frame.area(), picker.selected);
    if area.width < 3 || area.height < 3 {
        return;
    }
    let inner = popup_inner(frame, theme, area, " Flag Color ", theme.border());
    let rows = (first..8)
        .take(usize::from(inner.height))
        .map(|index| {
            let selected = index == picker.selected;
            let style = if selected {
                theme.text().add_modifier(Modifier::BOLD)
            } else {
                theme.text()
            };
            let spans = if let Some(&color) = FlagColor::ALL.get(index) {
                vec![
                    Span::raw(" "),
                    Span::styled(
                        flag_icon(app.flag_icon_style, app.flag_palette, Some(color)),
                        flag_color_style(color, app.flag_palette, theme),
                    ),
                    Span::raw(" "),
                    Span::raw(picker_label(index, app.flag_label(color))),
                ]
            } else {
                vec![
                    Span::raw("   "),
                    Span::raw(picker_label(index, "Clear flag")),
                ]
            };
            Line::from(spans).style(style)
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(rows).style(theme.text()), inner);
}

#[cfg(test)]
mod tests;
