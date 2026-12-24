use super::*;

#[test]
fn outgoing_review_state_is_ephemeral_and_draft_shape_is_unchanged() {
    let mut composer = Composer::new();
    composer.body = "draft content".into();
    composer.send_preview.mode = SendPreviewMode::Html;
    composer.send_preview.document.html_source = Some("<p>preview only</p>".into());
    composer.send_preview.navigation.row = 3;
    composer.send_preview.layout.text = "preview only".into();
    let draft = serde_json::to_value(&composer).unwrap();
    assert!(draft.get("send_preview").is_none());
    assert!(draft.get("preview_html_source").is_none());
    let recovered: Composer = serde_json::from_value(draft).unwrap();
    assert_eq!(recovered.body, composer.body);
    assert_eq!(recovered.send_preview.mode, SendPreviewMode::Plain);
    assert_eq!(
        recovered.send_preview.navigation,
        ReaderNavigation::default()
    );
    assert!(recovered.send_preview.document.html_source.is_none());
    assert!(recovered.send_preview.layout.rows.is_empty());
}
