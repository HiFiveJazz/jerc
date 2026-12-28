use super::*;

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

#[test]
fn schedule_contexts_rebind_without_changing_mail_keys() {
    let map = Keymap::parse(
        "[schedule_custom]\n\"next month or hour\" = 'Alt-l'\n[schedule_presets]\n\"next delivery option (counts allowed)\" = 'n'\n[scheduled]\n\"cancel selected scheduled email\" = 'x'",
    ).unwrap();
    assert_eq!(map.translate("schedule_custom", parse_key("Alt-l").unwrap()), parse_key("L").unwrap());
    assert_eq!(map.translate("schedule_custom", parse_key("L").unwrap()).code, KeyCode::Null);
    assert_eq!(map.translate("schedule_presets", parse_key("n").unwrap()), parse_key("j").unwrap());
    assert_eq!(map.translate("scheduled", parse_key("x").unwrap()), parse_key("d").unwrap());
    assert_eq!(map.translate("mail", parse_key("x").unwrap()), parse_key("x").unwrap());
    assert!(Keymap::parse("[schedule_presets]\n\"next delivery option (counts allowed)\" = '2'").is_err());
}

#[test]
fn schedule_help_rebind_persists_new_sections() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config.toml");
    let mut map = Keymap::load(&config).unwrap();
    let entry = entries("schedule_custom").into_iter()
        .find(|entry| entry.description == "next day or minute").unwrap();
    assert_eq!(map.rebind("schedule_custom", entry, parse_key("x").unwrap()).unwrap(), Vec::<String>::new());
    let restored = Keymap::load(&config).unwrap();
    assert_eq!(restored.display_key("schedule_custom", entry), "x");
    assert_eq!(restored.translate("schedule_custom", parse_key("x").unwrap()), parse_key("l").unwrap());
}
