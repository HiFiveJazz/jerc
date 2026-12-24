use super::*;
#[test]
fn warning_color_from_theme_is_available_for_attachment_glyph() {
    let theme = parse_theme(r##"{"id":"test","warning":"#e0af68"}"##, "test").unwrap();
    assert_eq!(theme.warning, Color::Rgb(224, 175, 104));
}
