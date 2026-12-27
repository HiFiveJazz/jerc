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

#[test]
fn named_action_replaces_default_and_supports_multiple_keys() {
    let map = Keymap::parse("[mail]\n\"delete mail (confirm)\" = ['x', 'Alt-x']").unwrap();
    assert_eq!(map.translate("mail", parse_key("x").unwrap()), parse_key("d").unwrap());
    assert_eq!(map.translate("mail", parse_key("Alt-x").unwrap()), parse_key("d").unwrap());
    assert_eq!(map.translate("mail", parse_key("d").unwrap()).code, KeyCode::Null);
    let entry = super::entries("mail").into_iter().find(|entry| entry.description == "delete mail (confirm)").unwrap();
    assert_eq!(map.display_key("mail", entry), "x / Alt-x");
}

#[test]
fn generated_catalog_is_valid_and_rejects_collisions() {
    let text = toml::to_string_pretty(&super::defaults()).unwrap();
    assert!(Keymap::parse(&text).is_ok());
    assert!(Keymap::parse("[mail]\n\"delete mail (confirm)\" = 'a'").is_err());
}

#[test]
fn rebinding_steals_an_editable_key_and_persists_the_unbound_action() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config.toml");
    let mut map = Keymap::load(&config).unwrap();
    let entry = entries("mail").into_iter()
        .find(|entry| entry.description == "delete mail (confirm)").unwrap();
    let archive = entries("mail").into_iter()
        .find(|entry| entry.description == "archive selected message").unwrap();
    let displaced = map.rebind("mail", entry, parse_key("a").unwrap()).unwrap();
    assert_eq!(displaced, ["archive selected message is now unbound"]);
    assert_eq!(map.display_key("mail", archive), "Unbound");
    let restored = Keymap::load(&config).unwrap();
    assert_eq!(restored.display_key("mail", archive), "Unbound");
    assert_eq!(restored.translate("mail", parse_key("a").unwrap()), parse_key("d").unwrap());
    assert_eq!(restored.translate("mail", parse_key("d").unwrap()).code, KeyCode::Null);
}
