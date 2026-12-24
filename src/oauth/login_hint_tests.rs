//! Login hints use the configured login, not unverified token claims.
use super::*;
use crate::config::Config;

fn account(provider: &str, source: &str, email: Option<&str>) -> AccountConfig {
    // Unique account names keep this offline suite away from real registration
    // files, even when developers run it with their usual config directory.
    let root = tempfile::tempdir().unwrap();
    let name = format!(
        "login-hint-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    );
    let mut account = Config::single_maildir(name, root.path().into())
        .accounts
        .remove(0);
    account.source = source.into();
    account.email = email.map(str::to_owned);
    account.oauth = Some(OAuthConfig {
        provider: provider.into(),
        client_id: Some(if provider == "google" {
            "example.apps.googleusercontent.com".into()
        } else {
            "example-client".into()
        }),
        issuer: (provider == "open").then(|| "https://mail.example.test".into()),
        ..Default::default()
    });
    account
}

fn assert_hint(account: &AccountConfig, expected: Option<&str>) {
    let mut settings = OAuthSettings::for_account(account).unwrap().unwrap();
    assert_eq!(settings.login_hint.as_deref(), expected);
    if settings.provider == "open" {
        // Stand in for a successfully discovered authorization endpoint.
        // Do not fetch metadata or dynamically register a client in tests.
        settings.auth_endpoint = "https://mail.example.test/authorize".into();
    }
    let redirect = if settings.flow == LoginFlow::NativeClient {
        MICROSOFT_NATIVE_REDIRECT
    } else {
        "http://127.0.0.1:34567/oauth/callback"
    };
    let (url, _, _) = settings.authorization_url(redirect).unwrap();
    let hints: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| key == "login_hint")
        .map(|(_, value)| value.into_owned())
        .collect();
    assert_eq!(
        hints,
        expected.into_iter().map(str::to_owned).collect::<Vec<_>>()
    );
    assert!(
        url.query_pairs()
            .any(|(key, value)| { key == "code_challenge_method" && value == "S256" })
    );
}

#[test]
fn stalwart_jmap_hint_uses_mailbox_login_including_encoded_address() {
    let mut account = account(
        "open",
        "jmaps://hi%40example.test@mail.example.test",
        Some("alias@example.test"),
    );
    // A full source URI is authoritative, even if a stale shorthand field
    // or a different outgoing identity is present.
    account.imap_username = Some("admin@example.test".into());
    account.smtp_username = Some("sender@example.test".into());
    assert_hint(&account, Some("hi@example.test"));
}

#[test]
fn imap_gmail_hint_decodes_username_but_does_not_copy_uri_credentials() {
    let account = account(
        "google",
        "imaps://alice%2Bwork%40gmail.com:secret@imap.gmail.com?client_secret=never-hint",
        None,
    );
    assert_hint(&account, Some("alice+work@gmail.com"));
}

#[test]
fn microsoft_shorthand_login_takes_precedence_over_display_email() {
    let mut account = account("microsoft", "imap", Some("alias@example.edu"));
    account.imap_username = Some("netid@example.edu".into());
    account.smtp_username = Some("different@example.edu".into());
    account.outgoing = Some("smtp".into());
    account.imap_host = Some("outlook.office365.com".into());
    account.smtp_host = Some("smtp.office365.com".into());
    assert_hint(&account, Some("netid@example.edu"));
    // Match the behavior after Config::load expands the shorthand URI.
    account.normalize_shorthand().unwrap();
    assert_hint(&account, Some("netid@example.edu"));
    account.oauth.as_mut().unwrap().flow = Some("nativeclient".into());
    assert_hint(&account, Some("netid@example.edu"));
}

#[test]
fn email_is_used_when_no_distinct_login_is_configured() {
    let account = account("google", "imap", Some("alice@gmail.com"));
    assert_hint(&account, Some("alice@gmail.com"));
}

#[test]
fn outgoing_login_is_used_for_maildir_with_authenticated_smtp() {
    let mut account = account(
        "microsoft",
        "maildir:///tmp/mail",
        Some("alias@example.edu"),
    );
    account.outgoing = Some("smtps://actual%40example.edu@smtp.example.edu".into());
    assert_hint(&account, Some("actual@example.edu"));
    account.outgoing = Some("smtp".into());
    account.smtp_username = Some("short-login".into());
    assert_hint(&account, Some("short-login"));
    account.outgoing = Some("smtps+none://relay-user@smtp.example.edu".into());
    assert_hint(&account, Some("alias@example.edu"));
}

#[test]
fn explicit_hint_overrides_login_and_empty_hint_disables_prefill() {
    let mut account = account(
        "microsoft",
        "imaps://delegate%40example.edu@imap.example.edu",
        Some("mailbox@example.edu"),
    );
    account.oauth.as_mut().unwrap().login_hint = Some("owner@example.edu".into());
    assert_hint(&account, Some("owner@example.edu"));
    account.oauth.as_mut().unwrap().login_hint = Some(String::new());
    assert_hint(&account, None);
}

#[test]
fn missing_or_invalid_derived_identity_is_not_sent_as_a_hint() {
    let mut account = account("google", "maildir:///tmp/mail", None);
    assert_hint(&account, None);
    account.email = Some("bad\nidentity@example.test".into());
    assert_hint(&account, None);
    account.email = Some("not-an-email-address".into());
    assert_hint(&account, None);
    account.email = Some(format!("{}@example.test", "x".repeat(255)));
    assert_hint(&account, None);
    account.email = None;
    account.source = "imaps://bad%0Aidentity@imap.gmail.com".into();
    assert_hint(&account, None);
    let long_hint = "x".repeat(255);
    for invalid in [" ", "bad\nidentity", long_hint.as_str()] {
        account.oauth.as_mut().unwrap().login_hint = Some(invalid.into());
        assert!(OAuthSettings::for_account(&account).is_err());
    }
}

fn microsoft_wizard() -> crate::setup::SetupWizard {
    use crate::setup::{
        AUTH_METHOD, CLIENT_ID, EMAIL, IMAP_HOST, IMAP_LOGIN, IMAP_PORT, NAME, PROVIDER, SMTP_HOST,
        SMTP_PORT, SetupWizard,
    };
    let mut wizard = SetupWizard::new(true);
    wizard.fields[EMAIL] = "alias@example.edu".into();
    wizard.fields[NAME] = account("microsoft", "imap", None).name;
    wizard.fields[PROVIDER] = "Microsoft 365".into();
    wizard.fields[AUTH_METHOD] = "OAuth2".into();
    wizard.fields[IMAP_HOST] = "outlook.office365.com".into();
    wizard.fields[SMTP_HOST] = "smtp.office365.com".into();
    wizard.fields[IMAP_PORT] = "993".into();
    wizard.fields[SMTP_PORT] = "587".into();
    wizard.fields[CLIENT_ID] = "example-client".into();
    wizard.fields[IMAP_LOGIN] = "netid@example.edu".into();
    wizard
}

#[test]
fn setup_wizard_provisional_account_uses_edited_login_before_saving() {
    let wizard = microsoft_wizard();
    let provisional = wizard.preview_account().unwrap();
    assert_hint(&provisional, Some("netid@example.edu"));
}

#[test]
fn global_empty_login_disables_all_configured_oauth_hints() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let google = account("google", "imap", None).name;
    let microsoft = account("microsoft", "imap", None).name;
    let accounts = format!(
        r#"
[[accounts]]
name = "{google}"
email = "alice@gmail.com"
source = "imap"
[accounts.oauth]
provider = "google"
client_id = "example.apps.googleusercontent.com"

[[accounts]]
name = "{microsoft}"
email = "alias@example.edu"
source = "imaps://netid%40example.edu@outlook.office365.com"
[accounts.oauth]
provider = "microsoft"
client_id = "example-client"
login_hint = "owner@example.edu"
"#
    );
    let disabled = format!("login = \"\"\n{accounts}");
    fs::write(&path, &disabled).unwrap();
    for config in [
        Config::load(Some(&path)).unwrap(),
        Config::load_or_empty(Some(&path)).unwrap(),
    ] {
        assert!(config.disable_login_hints);
        assert_eq!(config.accounts.len(), 2);
        for account in &config.accounts {
            assert_hint(account, None);
        }
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), disabled);

    // Removing the global setting restores both automatic and explicit hints
    // without needing to change the account's settings.
    fs::write(&path, &accounts).unwrap();
    let config = Config::load(Some(&path)).unwrap();
    assert!(!config.disable_login_hints);
    assert_hint(&config.accounts[0], Some("alice@gmail.com"));
    assert_hint(&config.accounts[1], Some("owner@example.edu"));
}

#[test]
fn first_run_global_opt_out_is_read_again_on_each_login_attempt() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let wizard = microsoft_wizard();

    // A new installation can sign in with the default hint before the config
    // even exists.
    let (provisional, duplicate) = wizard.preview_account_for_login(&path).unwrap();
    assert!(!duplicate);
    assert_hint(&provisional, Some("netid@example.edu"));

    // The user can create a config containing only the global opt-out, then
    // retry the same wizard without saving an account or restarting Jerc.
    for setting in ["login = \"\"\n", "login_hint = \"\"\n"] {
        fs::write(&path, setting).unwrap();
        let config = Config::load_or_empty(Some(&path)).unwrap();
        assert!(config.accounts.is_empty());
        assert!(config.disable_login_hints);
        assert!(
            Config::load_preferences_only(Some(&path))
                .unwrap()
                .disable_login_hints
        );
        let (provisional, duplicate) = wizard.preview_account_for_login(&path).unwrap();
        assert!(!duplicate);
        assert_hint(&provisional, None);
        assert_eq!(fs::read_to_string(&path).unwrap(), setting);
    }

    // An existing or newly configured account retains the opt-out on login,
    // but the duplicate-name protection remains active.
    fs::write(
        &path,
        format!(
            "login = \"\"\n[[accounts]]\nname = \"{}\"\nsource = \"maildir:///tmp/mail\"\n",
            wizard.fields[crate::setup::NAME]
        ),
    )
    .unwrap();
    let (provisional, duplicate) = wizard.preview_account_for_login(&path).unwrap();
    assert!(duplicate);
    assert_hint(&provisional, None);

    fs::write(&path, "[ui]\n").unwrap();
    let (provisional, duplicate) = wizard.preview_account_for_login(&path).unwrap();
    assert!(!duplicate);
    assert_hint(&provisional, Some("netid@example.edu"));
}
