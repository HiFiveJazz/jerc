use super::composer_body_view_width;

#[test]
fn all_messages_use_available_width_instead_of_a_reply_only_soft_margin() {
    assert_eq!(composer_body_view_width(140), 140);
    assert_eq!(composer_body_view_width(50), 50);
    assert_eq!(composer_body_view_width(0), 1);
}
