use super::*;

#[test]
fn aliases_are_contextual_and_not_recursive() {
    let map = Keymap::parse("[mail]\n x = 'j'\n j = 'k'\n[reader]\n x = 'y'").unwrap();
    let x = parse_key("x").unwrap();
    assert_eq!(map.translate("mail", x), parse_key("j").unwrap());
    assert_eq!(map.translate("reader", x), parse_key("y").unwrap());
    assert_eq!(map.translate("insert", x), x);
}

#[test]
fn rejects_invalid_bindings_and_preserves_escape() {
    assert!(Keymap::parse("[mail]\nEsc = 'q'").is_err());
    assert!(Keymap::parse("[mail]\nx = 'unknown'").is_err());
    assert!(Keymap::parse("[typo]\nx = 'q'").is_err());
}
