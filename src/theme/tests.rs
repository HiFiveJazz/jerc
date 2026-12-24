use std::collections::HashSet;

use super::{load_themes, parse_theme, theme_index};

#[test]
fn default_and_monochrome_highlight_current_line_and_make_it_bold() {
    use ratatui::style::{Color, Modifier};
    let themes = load_themes();
    for name in ["default", "monochrome"] {
        let theme = themes.iter().find(|theme| theme.id == name).unwrap();
        assert_ne!(theme.popup_bg, Color::Reset);
        assert_ne!(theme.current_line().bg, theme.status().bg);
        assert!(theme.current_line().add_modifier.contains(Modifier::BOLD));
    }
}

#[test]
fn builtin_tokyo_night_visual_color_matches_palette() {
    use ratatui::style::Color;
    let theme = parse_theme(include_str!("../../themes/tokyo-night.json"), "tokyo-night").unwrap();
    assert_eq!(theme.visual, Color::Rgb(187, 154, 247));
}

#[test]
fn all_builtin_visual_selections_preserve_foreground_and_modifiers() {
    use ratatui::style::{Color, Modifier, Style};
    let expected = [
        ("default", Color::Rgb(53, 70, 83)),
        ("nord", Color::Rgb(67, 76, 94)),
        ("gruvbox", Color::Rgb(80, 73, 69)),
        ("catppuccin", Color::Rgb(69, 71, 90)),
        ("tokyo-night", Color::Rgb(40, 52, 87)),
        ("monochrome", Color::Rgb(58, 58, 58)),
    ];
    assert_eq!(expected.len(), super::BUILTIN_THEMES.len());
    for ((id, json), (expected_id, bg)) in super::BUILTIN_THEMES.iter().zip(expected) {
        assert_eq!(*id, expected_id);
        let theme = parse_theme(json, id).unwrap();
        assert_eq!(theme.visual_selection_bg, bg);
        assert_ne!(bg, theme.selected_bg);
        assert_ne!(bg, theme.popup_bg);
        for color in [
            theme.foreground,
            theme.error,
            theme.unread,
            theme.visual,
            theme.accent,
        ] {
            let base = Style::default()
                .fg(color)
                .bg(theme.popup_bg)
                .add_modifier(Modifier::UNDERLINED | Modifier::ITALIC)
                .remove_modifier(Modifier::BOLD);
            assert_eq!(theme.visual_selection(base), base.bg(bg));
        }
    }
}

#[test]
fn custom_visual_selection_is_optional_and_overridable() {
    let old = parse_theme(r##"{"background":"#202020","primary":"#606060"}"##, "old").unwrap();
    assert_eq!(
        old.visual_selection_bg,
        ratatui::style::Color::Rgb(48, 48, 48)
    );
    let light =
        parse_theme(r##"{"background":"#f0f0f0","primary":"#707070"}"##, "light").unwrap();
    assert_eq!(
        light.visual_selection_bg,
        ratatui::style::Color::Rgb(208, 208, 208)
    );
    let custom = parse_theme(r##"{"visual_selection_bg":"#123456"}"##, "custom").unwrap();
    assert_eq!(
        custom.visual_selection_bg,
        ratatui::style::Color::Rgb(18, 52, 86)
    );
}

#[test]
fn built_in_theme_names_are_unique() {
    let themes = load_themes();
    let names: HashSet<_> = themes.iter().map(|theme| theme.id.as_str()).collect();
    assert_eq!(names.len(), themes.len());
}

#[test]
fn theme_lookup_is_case_insensitive_and_safe() {
    let themes = load_themes();
    assert_eq!(themes[theme_index(&themes, "NORD")].id, "nord");
    assert_eq!(themes[theme_index(&themes, "does-not-exist")].id, "default");
}

#[test]
fn flat_semantic_theme_json_is_supported() {
    let theme = parse_theme(
        r##"{"id":"mine","name":"Mine","primary":"#ff6600","success":"#00ff88","error":"#ff3333","warning":"#ffcc00","text_strong":"#ffffff","background":"#1a1a2e"}"##,
        "fallback",
    )
    .unwrap();
    assert_eq!(theme.id, "mine");
    assert_eq!(theme.name, "Mine");
}
