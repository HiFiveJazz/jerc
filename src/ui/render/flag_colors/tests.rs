use super::*;

#[test]
fn picker_labels_show_mnemonics_without_renaming_custom_labels() {
    let expected = [
        "[r]ed", "[o]range", "[y]ellow", "[g]reen", "[b]lue", "[p]urple", "gr[a]y",
    ];
    for (index, color) in FlagColor::ALL.into_iter().enumerate() {
        assert_eq!(picker_label(index, color.name()), expected[index]);
    }
    assert_eq!(picker_label(7, "Clear flag"), "[c]lear flag");
    assert_eq!(picker_label(0, "Urgent"), "[r] Urgent");
    assert_eq!(picker_label(6, "Read later"), "[a] Read later");
    assert_eq!(picker_label(1, "研究"), "[o] 研究");
    assert_eq!(picker_label(6, "GRAY"), "[a] GRAY");
}

#[test]
fn flag_glyphs_are_one_cell_and_keep_all_seven_colors() {
    let theme = crate::theme::load_themes().into_iter().next().unwrap();
    for palette in [
        FlagPalette::Default,
        FlagPalette::Protanopia,
        FlagPalette::Deuteranopia,
        FlagPalette::Tritanopia,
        FlagPalette::Monochrome,
    ] {
        for icon_style in [
            FlagIconStyle::Nerd,
            FlagIconStyle::Unicode,
            FlagIconStyle::Letter,
        ] {
            for color in FlagColor::ALL {
                let mut flags = MessageFlags::empty();
                flags.set_flag_color(Some(color));
                let span = flag_icon_span(flags, icon_style, palette, &theme).unwrap();
                assert_eq!(
                    span.content.as_ref(),
                    flag_icon(icon_style, palette, Some(color))
                );
                assert_eq!(UnicodeWidthStr::width(span.content.as_ref()), 1);
                assert_eq!(span.style.fg, flag_color_style(color, palette, &theme).fg);
                assert_eq!(span.style.bg, None);
                // Row selection backgrounds must not overwrite the icon color.
                assert_eq!(theme.current_line().patch(span.style).fg, span.style.fg);
                assert_eq!(theme.selected().patch(span.style).fg, span.style.fg);
            }
        }
    }
}

#[test]
fn accessibility_palettes_preserve_distinct_flag_identities() {
    let theme = crate::theme::load_themes().into_iter().next().unwrap();
    for palette in [
        FlagPalette::Default,
        FlagPalette::Protanopia,
        FlagPalette::Deuteranopia,
        FlagPalette::Tritanopia,
    ] {
        for (index, color) in FlagColor::ALL.into_iter().enumerate() {
            for other in FlagColor::ALL.into_iter().skip(index + 1) {
                assert_ne!(
                    flag_color_style(color, palette, &theme).fg,
                    flag_color_style(other, palette, &theme).fg
                );
            }
        }
    }
    for (index, color) in FlagColor::ALL.into_iter().enumerate() {
        let expected = ["R", "O", "Y", "G", "B", "P", "A"][index];
        assert_eq!(
            flag_icon(FlagIconStyle::Letter, FlagPalette::Default, Some(color)),
            expected
        );
        assert_eq!(
            flag_icon(FlagIconStyle::Nerd, FlagPalette::Monochrome, Some(color)),
            expected
        );
    }
}

#[test]
fn unflagged_messages_have_no_icon_and_reserved_colors_stay_visible() {
    let theme = crate::theme::load_themes().into_iter().next().unwrap();
    let mut flags = MessageFlags::empty();
    assert!(flag_icon_span(flags, FlagIconStyle::Nerd, FlagPalette::Default, &theme).is_none());
    flags.set_flag_color(Some(FlagColor::Red));
    for keyword in FlagColor::KEYWORDS {
        flags.set_color_keyword(keyword);
    }
    let span =
        flag_icon_span(flags, FlagIconStyle::Nerd, FlagPalette::Default, &theme).unwrap();
    assert_eq!(span.content.as_ref(), FLAG_ICON);
    assert_eq!(span.style.fg, theme.muted().fg);
}
