use super::{
    HtmlImageCandidate, HtmlLine, HtmlSpan, HtmlSpanStyle, MessageBody, MessageFlags, MessageId,
};

#[test]
fn rfc9979_colors_round_trip_and_preserve_unrelated_flags() {
    use super::FlagColor;
    for (index, color) in FlagColor::ALL.into_iter().enumerate() {
        let mut flags = MessageFlags::empty();
        flags.set(MessageFlags::SEEN, true);
        flags.set(MessageFlags::ANSWERED, true);
        flags.set_flag_color(Some(color));
        assert_eq!(flags.flag_color(), Some(color));
        assert!(flags.matches_flag_color(Some(color)));
        let mut decoded = MessageFlags::empty();
        decoded.set(MessageFlags::FLAGGED, true);
        for (bit, keyword) in FlagColor::KEYWORDS.into_iter().enumerate() {
            if index & (1 << bit) != 0 {
                decoded.set_color_keyword(&keyword.to_ascii_lowercase());
            }
        }
        assert_eq!(decoded.flag_color(), Some(color));
        assert!(decoded.matches_flag_color(Some(color)));
        flags.set_flag_color(None);
        assert!(flags.matches_flag_color(None));
        assert!(flags.contains(MessageFlags::SEEN));
        assert!(flags.contains(MessageFlags::ANSWERED));
    }
}

#[test]
fn rfc9979_ignores_unflagged_and_reserved_colors() {
    use super::FlagColor;
    let mut flags = MessageFlags::empty();
    for keyword in FlagColor::KEYWORDS {
        flags.set_color_keyword(keyword);
    }
    assert_eq!(flags.flag_color(), None);
    assert!(!flags.matches_flag_color(None));
    flags.set(MessageFlags::FLAGGED, true);
    assert_eq!(flags.flag_color(), None);
    flags.set_flag_color(Some(FlagColor::Red));
    assert!(flags.matches_flag_color(Some(FlagColor::Red)));
    flags.set_flag_color(None);
    assert_eq!(flags, MessageFlags::empty());
}

#[test]
fn maildir_flags_round_trip() {
    let flags = MessageFlags::from_maildir_suffix("SRFP");
    assert!(flags.contains(MessageFlags::SEEN));
    assert!(flags.contains(MessageFlags::ANSWERED));
    assert!(flags.contains(MessageFlags::FLAGGED));
    assert!(flags.contains(MessageFlags::FORWARDED));
    assert_eq!(flags.to_maildir_suffix(), "FPRS");
}

#[test]
fn message_ids_are_backend_opaque() {
    let a = MessageId("cur/123:2,S".into());
    let b = MessageId("cur/123:2,S".into());
    assert_eq!(a, b);
}

#[test]
fn html_link_at_tracks_the_visible_span_under_the_cursor() {
    let body = MessageBody {
        id: MessageId("links".into()),
        plain_text: None,
        plain_fallback: None,
        html_source: Some("<a href=\"https://example.com/one\">first</a> second".into()),
        html_text: Some("first second".into()),
        html_lines: Some(std::sync::Arc::new(vec![HtmlLine {
            spans: vec![
                HtmlSpan {
                    text: "first".into(),
                    style: HtmlSpanStyle {
                        link: Some("https://example.com/one".into()),
                        ..HtmlSpanStyle::default()
                    },
                },
                HtmlSpan {
                    text: " second".into(),
                    style: HtmlSpanStyle::default(),
                },
            ],
        }])),
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };
    assert_eq!(body.html_link_at(0, 0), Some("https://example.com/one"));
    assert_eq!(body.html_link_at(0, 4), Some("https://example.com/one"));
    assert_eq!(body.html_link_at(0, 5), None);
    assert_eq!(body.html_link_at(1, 0), None);
}

#[test]
fn html_images_skip_tracking_pixels_and_duplicate_sources() {
    let image_span = |source: &str| HtmlSpan {
        text: "image".into(),
        style: HtmlSpanStyle {
            image: Some(source.into()),
            ..HtmlSpanStyle::default()
        },
    };
    let body = MessageBody {
        id: MessageId("images".into()),
        plain_text: None,
        plain_fallback: None,
        html_source: Some("<img>".into()),
        html_text: Some("image".into()),
        html_lines: Some(std::sync::Arc::new(vec![HtmlLine {
            spans: vec![
                image_span("https://example.com/hero.png"),
                image_span("https://example.com/hero.png"),
                image_span("https://tracker.example/open/pixel.gif"),
                image_span("cid:embedded-logo"),
            ],
        }])),
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };
    assert_eq!(
        body.html_images(),
        vec!["https://example.com/hero.png".to_owned()]
    );
}

#[test]
fn html_image_candidates_follow_source_order_even_when_alt_is_empty() {
    let body = MessageBody {
        id: MessageId("source-order-images".into()),
        plain_text: None,
        plain_fallback: None,
        html_source: Some(
            r#"<img src="https://example.com/avatar.png" width="45" height="45" alt="">
                    <p>message</p>
                    <img src="https://example.com/footer-badge.png" width="120" height="40" alt="App Store">"#
                .into(),
        ),
        html_text: Some("message App Store".into()),
        // Simulate html2text exposing only the footer image because the
        // real header/avatar had empty alt text.
        html_lines: Some(std::sync::Arc::new(vec![HtmlLine {
            spans: vec![HtmlSpan {
                text: "App Store".into(),
                style: HtmlSpanStyle {
                    image: Some("https://example.com/footer-badge.png".into()),
                    ..HtmlSpanStyle::default()
                },
            }],
        }])),
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };

    assert_eq!(
        body.html_image_candidates(),
        vec![
            HtmlImageCandidate {
                source: "https://example.com/avatar.png".into(),
                width_px: Some(45),
                height_px: Some(45),
            },
            HtmlImageCandidate {
                source: "https://example.com/footer-badge.png".into(),
                width_px: Some(120),
                height_px: Some(40),
            },
        ]
    );
}

#[test]
fn html_image_candidates_prefer_largest_slice_in_same_alt_header_group() {
    let body = MessageBody {
        id: MessageId("composite-header".into()),
        plain_text: None,
        plain_fallback: None,
        html_source: Some(
            r#"<img src="https://example.com/left.png" width="60" alt="Walmart Plus Home page">
                    <img src="https://example.com/logo.png" width="150" alt="Walmart Plus Home page">
                    <img src="https://example.com/right.png" width="60" alt="Walmart Plus Home page">
                    <img src="https://example.com/body.png" width="300" alt="Body image">"#
                .into(),
        ),
        html_text: Some("message".into()),
        html_lines: None,
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };

    assert_eq!(
        body.html_images(),
        vec![
            "https://example.com/logo.png".to_owned(),
            "https://example.com/left.png".to_owned(),
            "https://example.com/right.png".to_owned(),
            "https://example.com/body.png".to_owned(),
        ]
    );
}

#[test]
fn html_image_candidates_keep_empty_alt_source_order() {
    let body = MessageBody {
        id: MessageId("empty-alt-order".into()),
        plain_text: None,
        plain_fallback: None,
        html_source: Some(
            r#"<img src="https://example.com/avatar.png" width="45" height="45" alt="">
                    <img src="https://example.com/hero.png" width="500" height="300" alt="">"#
                .into(),
        ),
        html_text: Some("message".into()),
        html_lines: None,
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };

    assert_eq!(
        body.html_images(),
        vec![
            "https://example.com/avatar.png".to_owned(),
            "https://example.com/hero.png".to_owned(),
        ]
    );
}

#[test]
fn html_image_candidates_skip_hidden_and_tiny_source_images() {
    let body = MessageBody {
        id: MessageId("filtered-source-images".into()),
        plain_text: None,
        plain_fallback: None,
        html_source: Some(
            r#"<img src="https://example.com/hidden.png" style="display:none" width="90" height="60">
                    <img src="https://example.com/shim.png" width="1" height="1">
                    <img src="https://example.com/hero.png" width="90" height="60">"#
                .into(),
        ),
        html_text: Some("hero".into()),
        html_lines: None,
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };

    assert_eq!(
        body.html_images(),
        vec!["https://example.com/hero.png".to_owned()]
    );
}

#[test]
fn html_image_candidates_prefer_inline_css_pixel_size_hints() {
    let source = "https://example.com/logo@2x.png?a=1&b=2";
    let body = MessageBody {
        id: MessageId("sized-image".into()),
        plain_text: None,
        plain_fallback: None,
        html_source: Some(
            r#"<img src="https://example.com/logo@2x.png?a=1&amp;b=2" width="74" height="24" style="width: 148px; height: 48px">"#
                .into(),
        ),
        html_text: Some("logo".into()),
        html_lines: Some(std::sync::Arc::new(vec![HtmlLine {
            spans: vec![HtmlSpan {
                text: "logo".into(),
                style: HtmlSpanStyle {
                    image: Some(source.into()),
                    ..HtmlSpanStyle::default()
                },
            }],
        }])),
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };

    assert_eq!(
        body.html_image_candidates(),
        vec![HtmlImageCandidate {
            source: source.into(),
            width_px: Some(148),
            height_px: Some(48),
        }]
    );
}

#[test]
fn body_falls_back_to_html_when_plain_is_empty() {
    let body = MessageBody {
        id: MessageId("1".into()),
        plain_text: Some("   ".into()),
        plain_fallback: None,
        html_source: Some("<b>HTML version</b>".into()),
        html_text: Some("HTML version".into()),
        html_lines: None,
        html_renderer: Some("test".into()),
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };
    assert_eq!(body.display_text(false), "HTML version");
    assert!(body.plain_is_empty());
}
