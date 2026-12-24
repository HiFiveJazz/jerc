//! Lightweight RFC-style email quote highlighting, independent of Tree-sitter.
//! Mail quotes are not a programming language: only explicit `>` prefixes
//! count as quote depth. This avoids miscoloring arbitrary text and diffs.

use ratatui::style::{Modifier, Style};

use crate::theme::Theme;

/// (nesting depth, byte offset after the `>` prefix and its separators).
/// Works with `> foo`, `>> foo`, `> > foo` and indented variants.
pub(super) fn quote_prefix(line: &str) -> (usize, usize) {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let mut offset = line.len() - trimmed.len();
    let bytes = line.as_bytes();
    let mut depth = 0;
    while bytes.get(offset) == Some(&b'>') {
        depth += 1;
        offset += 1;
        // Mailing-list clients vary between `>>`, `> >`, and `>   >`.
        // Consume spaces and tabs between quote markers and before the body.
        while matches!(bytes.get(offset).copied(), Some(b' ' | b'\t')) {
            offset += 1;
        }
    }
    if depth == 0 { (0, 0) } else { (depth, offset) }
}

/// Remove quotation markers while preserving the leading Git diff context
/// space. `quote_prefix` intentionally consumes all whitespace for styling;
/// diff parsing must only remove one separator after the final marker.
pub(super) fn quoted_patch_payload(mut line: &str, depth: usize) -> &str {
    line = line.trim_start_matches([' ', '\t']);
    for level in 0..depth {
        if let Some(after) = line.strip_prefix('>') {
            line = after;
        }
        if let Some(after) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            line = after;
        }
        if level + 1 < depth {
            line = line.trim_start_matches([' ', '\t']);
        }
    }
    line
}

/// A visible attribution separates the writer's reply from the quoted mail.
/// Keep the rule narrow so ordinary prose ending in a colon remains normal.
pub(super) fn is_reply_attribution(text: &str) -> bool {
    let (_, start) = quote_prefix(text);
    let body = if start > 0 { &text[start..] } else { text };
    let body = body.trim();
    body.starts_with("On ") && body.ends_with(" wrote:")
}

/// Quotation levels must not reuse the red/green/blue palette reserved for
/// Git diffs. Derive readable violet, amber, and blended rose tones from the
/// active theme instead of making the first level nearly invisible (muted).
/// Cycling the palette also makes older quoted conversations distinguishable.
pub(super) fn quoted_body_style(depth: usize, theme: &Theme) -> Style {
    let color = match depth.saturating_sub(1) % 3 {
        0 => theme.visual,
        1 => theme.warning,
        _ => match (theme.visual, theme.warning) {
            (ratatui::style::Color::Rgb(vr, vg, vb), ratatui::style::Color::Rgb(wr, wg, wb)) => {
                let average = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
                ratatui::style::Color::Rgb(average(vr, wr), average(vg, wg), average(vb, wb))
            }
            _ => theme.foreground,
        },
    };
    Style::default().fg(color)
}

pub(super) fn quoted_prefix_style(depth: usize, theme: &Theme) -> Style {
    quoted_body_style(depth, theme).add_modifier(Modifier::BOLD)
}

pub(super) fn attribution_style(theme: &Theme) -> Style {
    Style::default()
        .fg(theme.visual)
        .add_modifier(Modifier::BOLD)
}

#[cfg(test)]
mod tests;
