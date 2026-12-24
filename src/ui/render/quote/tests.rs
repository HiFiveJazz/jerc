use super::{
    is_reply_attribution, quote_prefix, quoted_body_style, quoted_patch_payload,
    quoted_prefix_style,
};
use crate::theme::load_themes;
use ratatui::style::Modifier;

#[test]
fn nested_quotes_are_counted_without_losing_utf8_body_boundaries() {
    assert_eq!(quote_prefix("Hello > world"), (0, 0));
    assert_eq!(quote_prefix("> Original"), (1, 2));
    assert_eq!(quote_prefix("> > Another"), (2, 4));
    assert_eq!(quote_prefix("  >>> Héllo"), (3, 6));
    assert_eq!(quote_prefix(">> ✅"), (2, 3));
    assert_eq!(quote_prefix("   -EIO"), (0, 0));
    assert_eq!(quote_prefix(">   >\tOlder reply"), (2, 6));
    assert_eq!(quote_prefix("  >  >>  Older reply"), (3, 9));
}

#[test]
fn quote_levels_are_readable_and_do_not_borrow_diff_colors() {
    for theme in load_themes() {
        let first = quoted_body_style(1, &theme);
        let second = quoted_body_style(2, &theme);
        let third = quoted_body_style(3, &theme);
        assert_eq!(first.fg, Some(theme.visual));
        assert_eq!(second.fg, Some(theme.warning));
        assert_ne!(first.fg, Some(theme.accent), "{}", theme.id);
        // The monochrome palette intentionally uses white for several
        // semantic colors, so it cannot promise distinct hues.
        if theme.id != "monochrome" {
            assert_ne!(second.fg, Some(theme.error), "{}", theme.id);
        }
        assert_ne!(first.fg, third.fg, "{}", theme.id);
        assert_eq!(quoted_prefix_style(2, &theme).fg, second.fg);
        assert!(
            quoted_prefix_style(2, &theme)
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }
}

#[test]
fn unquoted_payload_retains_context_line_space() {
    assert_eq!(quoted_patch_payload("> +added", 1), "+added");
    assert_eq!(quoted_patch_payload("> -removed", 1), "-removed");
    assert_eq!(quoted_patch_payload(">  context", 1), " context");
    assert_eq!(quoted_patch_payload("> > +added", 2), "+added");
    assert_eq!(quoted_patch_payload(">>  context", 2), " context");
}

#[test]
fn attribution_is_distinguished_from_plain_prose() {
    assert!(is_reply_attribution("On Mon, Nov 2, Alice wrote:"));
    assert!(is_reply_attribution("> On Mon, Nov 2, Alice wrote:"));
    assert!(!is_reply_attribution("The writer wrote:"));
    assert!(!is_reply_attribution("This is my reply"));
}
