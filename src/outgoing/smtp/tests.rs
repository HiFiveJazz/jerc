#[test]
fn password_backend_reads_wizard_private_credential_file() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "generated account password").unwrap();
    let command = format!("@file:{}", file.path().display());
    assert_eq!(
        super::run_credential_command(&command).unwrap(),
        "generated account password"
    );
}
use super::{
    SmtpAuth, SmtpSource, is_microsoft_smtp_host, oauthbearer_initial_response,
    smtp_advertises_oauthbearer, xoauth2_initial_response,
};
use lettre::transport::smtp::response::Response;

#[test]
fn unauthenticated_smtp_never_uses_oauth_tokens() {
    let config: crate::config::Config = toml::from_str(
        r#"
            [[accounts]]
            name = "University"
            email = "user@example.edu"
            source = "imap"
            imap_host = "outlook.office365.com"
            [accounts.oauth]
            provider = "microsoft"
            client_id = "test-public-client"
        "#,
    )
    .unwrap();
    let source = SmtpSource::parse("smtp+none://user%40example.edu@relay.example.edu:587")
        .unwrap()
        .with_account_oauth(&config.accounts[0])
        .unwrap();
    assert_eq!(source.auth, SmtpAuth::None);
    assert!(source.account_oauth.is_none());
    assert_eq!(
        source
            .credential(Some("nonexistent-credential-command"))
            .unwrap(),
        ""
    );
}

#[test]
fn explicit_password_smtp_with_oauth_account_is_rejected() {
    let config: crate::config::Config = toml::from_str(
        r#"
            [[accounts]]
            name = "University"
            email = "user@example.edu"
            source = "imap"
            imap_host = "outlook.office365.com"
            [accounts.oauth]
            provider = "microsoft"
            client_id = "test-public-client"
        "#,
    )
    .unwrap();
    for scheme in ["smtps+login", "smtp+plain"] {
        let uri = format!("{scheme}://user%40example.edu@relay.example.edu");
        assert!(
            SmtpSource::parse(&uri)
                .unwrap()
                .with_account_oauth(&config.accounts[0])
                .is_err()
        );
    }
}

#[test]
fn parses_secure_password_smtp() {
    let source =
        SmtpSource::parse("smtps://user%40example.com:app%20password@smtp.example.com:465")
            .unwrap();
    assert_eq!(source.username, "user@example.com");
    assert_eq!(source.auth, SmtpAuth::Auto);
    assert_eq!(source.port, 465);
    assert!(!source.redacted().contains("password"));
}

#[test]
fn parses_xoauth2_refresh_source_without_exposing_token() {
    let source = SmtpSource::parse(
        "smtp+xoauth2://user%40example.com:refresh-token@smtp.example.com:587?token_endpoint=https%3A%2F%2Foauth.example.com%2Ftoken&client_id=abc",
    )
    .unwrap();
    assert_eq!(source.auth, SmtpAuth::XOAuth2);
    let debug = format!("{source:?}");
    assert!(!debug.contains("refresh-token"));
    assert!(!debug.contains("client_id=abc"));
}

#[test]
fn auto_smtp_with_refresh_endpoint_never_downgrades_to_password() {
    let source = SmtpSource::parse(
        "smtps://a%40example.org:refresh@smtp.example.org:465?token_endpoint=https%3A%2F%2Foauth.example.org%2Ftoken"
    ).unwrap();
    assert_eq!(source.auth, SmtpAuth::OAuthBearer);
    let explicit =
        SmtpSource::parse("smtp+plain://a%40example.org:pw@smtp.example.org:587").unwrap();
    assert_eq!(explicit.auth, SmtpAuth::Plain);
}

#[test]
fn parses_both_oauthbearer_tls_schemes() {
    let implicit = SmtpSource::parse(
        "smtps+oauthbearer://alice%40example.org:refresh-secret@smtp.example.org:465?token_endpoint=https%3A%2F%2Foauth.example.org%2Ftoken",
    ).unwrap();
    assert_eq!(implicit.auth, SmtpAuth::OAuthBearer);
    assert_eq!(implicit.port, 465);
    let explicit =
        SmtpSource::parse("smtp+oauthbearer://alice%40example.org:secret@smtp.example.org:587")
            .unwrap();
    assert_eq!(explicit.auth, SmtpAuth::OAuthBearer);
    assert_eq!(explicit.port, 587);
    assert!(!format!("{implicit:?}").contains("refresh-secret"));
    assert!(!implicit.redacted().contains("refresh-secret"));
}

#[test]
fn rejects_insecure_oauthbearer_token_endpoint() {
    let result = SmtpSource::parse(
        "smtp+oauthbearer://alice%40example.org:secret@smtp.example.org:587?token_endpoint=http%3A%2F%2Flocalhost%2Ftoken",
    );
    assert!(result.is_err());
}

#[test]
fn oauthbearer_initial_response_uses_rfc_7628_layout_and_gs2_escape() {
    let frame = oauthbearer_initial_response(
        "alice,test=one@example.org",
        "smtp.example.org",
        587,
        "opaque.token",
    )
    .unwrap();
    assert_eq!(
        frame,
        "n,a=alice=2Ctest=3Done@example.org,\x01host=smtp.example.org\x01port=587\x01auth=Bearer opaque.token\x01\x01"
    );
    assert!(
        oauthbearer_initial_response("alice\r\nINJECT", "smtp.example.org", 587, "token")
            .is_err()
    );
    assert!(
        oauthbearer_initial_response("alice", "smtp.example.org", 587, "token\x01INJECT")
            .is_err()
    );
}

#[test]
fn exchange_online_hosts_are_recognized_for_xoauth2() {
    assert!(is_microsoft_smtp_host("smtp.office365.com"));
    assert!(is_microsoft_smtp_host("SMTP-MAIL.OUTLOOK.COM"));
    assert!(!is_microsoft_smtp_host("smtp.example.com"));
}

#[test]
fn microsoft_two_step_xoauth2_payload_has_required_frame() {
    assert_eq!(
        xoauth2_initial_response("user@example.edu", "opaque.token").unwrap(),
        "user=user@example.edu\x01auth=Bearer opaque.token\x01\x01"
    );
    assert!(xoauth2_initial_response("u\r\nINJECT", "token").is_err());
    assert!(xoauth2_initial_response("user", "token\x01INJECT").is_err());
}

#[test]
fn smtp_auth_capabilities_are_checked_after_tls() {
    let supported: Response =
        "250-smtp.example.org Hello\r\n250-AUTH LOGIN PLAIN OAUTHBEARER\r\n250 SIZE 12000\r\n"
            .parse()
            .unwrap();
    let unsupported: Response =
        "250-smtp.gmail.com Hello\r\n250-AUTH PLAIN LOGIN XOAUTH2\r\n250 SIZE 12000\r\n"
            .parse()
            .unwrap();
    assert!(smtp_advertises_oauthbearer(&supported));
    assert!(!smtp_advertises_oauthbearer(&unsupported));
}
