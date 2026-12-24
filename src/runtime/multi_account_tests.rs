use super::{safe_scheme, validate_account_configuration};
use crate::config::Config;

#[test]
fn malformed_smtp_disables_sending_without_disabling_receiving() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Primary"
            source = "maildir:///tmp/primary"
            outgoing = "smtps://user:password@smtp.example.net:465"
            [[accounts]]
            name = "Secondary"
            source = "maildir:///tmp/secondary"
            outgoing = "imaps://sensitive:secret@imap.example.net:993"
        "#,
    )
    .unwrap();
    let (validated, errors) = validate_account_configuration(config).unwrap();
    assert_eq!(validated.accounts.len(), 2);
    assert!(validated.accounts[0].outgoing.is_some());
    assert!(validated.accounts[1].outgoing.is_none());
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("Secondary"));
    assert!(errors[0].contains("receiving works") || errors[0].contains("Receiving works"));
    assert!(!errors.join(" ").contains("secret"));
}

#[test]
fn secure_jmap_and_pop3_sources_are_valid_accounts() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Jmap"
            source = "jmaps://user:secret@mail.example.net"
            [[accounts]]
            name = "Pop3"
            source = "pop3s://user:secret@mail.example.net"
        "#,
    )
    .unwrap();
    let (validated, warnings) = validate_account_configuration(config).unwrap();
    assert_eq!(validated.accounts.len(), 2);
    assert!(warnings.is_empty());
}

#[test]
fn invalid_incoming_skips_only_that_account() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Broken"
            source = "ftp://user:secret@server.example.net"
            [[accounts]]
            name = "Working"
            source = "maildir:///tmp/working"
        "#,
    )
    .unwrap();
    let (validated, warnings) = validate_account_configuration(config).unwrap();
    assert_eq!(validated.accounts.len(), 1);
    assert_eq!(validated.accounts[0].name, "Working");
    assert!(warnings[0].contains("Broken"));
    assert!(!warnings[0].contains("secret"));
}

#[test]
fn invalid_shorthand_does_not_block_other_accounts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        r#"
            [[accounts]]
            name = "Broken"
            email = "person@custom.example"
            incoming = "imap"
            outgoing = "smtp"
            [[accounts]]
            name = "Working"
            email = "worker@gmail.com"
            incoming = "imap"
            outgoing = "smtp"
        "#,
    )
    .unwrap();
    let config = Config::load(Some(&path)).unwrap();
    let (validated, warnings) = validate_account_configuration(config).unwrap();
    assert_eq!(validated.accounts.len(), 1);
    assert_eq!(validated.accounts[0].name, "Working");
    assert!(warnings[0].contains("imap_host"));
}

#[test]
fn no_valid_incoming_accounts_returns_safe_error() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Broken"
            source = "ftp://user:secret@server.example.net"
        "#,
    )
    .unwrap();
    let error = match validate_account_configuration(config) {
        Ok(_) => panic!("expected invalid config"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("no usable incoming accounts"));
    assert!(!error.contains("secret"));
    assert_eq!(safe_scheme("imaps://username:secret@host"), "imaps");
    assert_eq!(safe_scheme("username:secret@host"), "<invalid>");
}
