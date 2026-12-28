use super::{
    known_provider, lookup_urls, mx_base_domain, mx_hosts, parse_autoconfig,
    parse_autoconfig_with_domain, parse_dns_answers, provider_from_dns,
};

const PACC_OAUTH: &str = r#"{
        "protocols": {
          "imap": {"host": "mail.fivejazz.com"},
          "submit": {"host": "mail.fivejazz.com"},
          "jmap": {"url": "https://mail.fivejazz.com/jmap/session"}
        },
        "authentication": {"oauth-public": {"issuer": "https://mail.fivejazz.com"}, "password": true},
        "info": {"provider": {"name": "FiveJazz Mail"}}
    }"#;

const VALID_OAUTH_METADATA: &str = r#"{
        "issuer": "https://mail.fivejazz.com",
        "authorization_endpoint": "https://mail.fivejazz.com/auth/authorize",
        "token_endpoint": "https://mail.fivejazz.com/auth/token",
        "registration_endpoint": "https://mail.fivejazz.com/auth/register",
        "code_challenge_methods_supported": ["S256"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "scopes_supported": ["urn:ietf:params:oauth:scope:mail", "openid"]
    }"#;

#[test]
fn pacc_selects_oauth_and_preserves_non_google_issuer() {
    let config = super::parse_pacc("hi@fivejazz.com", PACC_OAUTH).unwrap();
    assert_eq!(config.imap.auth, "OAuth2");
    assert_eq!(config.smtp.auth, "OAuth2");
    assert_eq!(config.imap.port, 993);
    assert_eq!(config.smtp.port, 465);
    assert_eq!(config.provider, "FiveJazz Mail");
    assert_eq!(
        config.oauth_issuer.as_deref(),
        Some("https://mail.fivejazz.com")
    );
    assert!(config.to_toml().contains("provider = \"open\""));
    assert!(
        config
            .to_toml()
            .contains("issuer = \"https://mail.fivejazz.com\"")
    );
    let parsed: crate::config::Config = toml::from_str(&config.to_toml()).unwrap();
    assert_eq!(parsed.accounts[0].oauth.as_ref().unwrap().provider, "open");
}

#[test]
fn pacc_allows_password_only_servers() {
    let input = PACC_OAUTH.replace(
        r#""oauth-public": {"issuer": "https://mail.fivejazz.com"}, "password": true"#,
        r#""password": true"#,
    );
    let config = super::parse_pacc("hi@fivejazz.com", &input).unwrap();
    assert_eq!(config.oauth_issuer, None);
    assert_eq!(config.imap.auth, "password-cleartext");
    assert!(!config.to_toml().contains("[accounts.oauth]"));
}

#[test]
fn pacc_rejects_no_supported_auth_and_missing_hosts() {
    let no_auth = PACC_OAUTH.replace(
        r#""oauth-public": {"issuer": "https://mail.fivejazz.com"}, "password": true"#,
        r#""password": false"#,
    );
    assert!(super::parse_pacc("hi@fivejazz.com", &no_auth).is_err());
    let no_smtp = PACC_OAUTH.replace(
        r#""submit": {"host": "mail.fivejazz.com"}"#,
        r#""submit": {}"#,
    );
    assert!(super::parse_pacc("hi@fivejazz.com", &no_smtp).is_err());
    let invalid_host = PACC_OAUTH.replace("mail.fivejazz.com\"},", "evil.test:25\"},");
    assert!(super::parse_pacc("hi@fivejazz.com", &invalid_host).is_err());
}

#[test]
fn pacc_rejects_unencrypted_or_malformed_issuer() {
    let unencrypted = PACC_OAUTH.replace(
        "https://mail.fivejazz.com\"}, \"password",
        "http://mail.fivejazz.com\"}, \"password",
    );
    assert!(super::parse_pacc("hi@fivejazz.com", &unencrypted).is_err());
    assert!(super::parse_pacc("missing-at", PACC_OAUTH).is_err());
    assert!(super::parse_pacc("hi@fivejazz.com", "not json").is_err());
}

#[test]
fn dns_allows_only_expected_srv_and_pacc_labels() {
    assert!(super::valid_dns_query_name(
        "_ua-auto-config.fivejazz.com",
        16
    ));
    assert!(super::valid_dns_query_name("_imaps._tcp.fivejazz.com", 33));
    assert!(super::valid_dns_query_name(
        "_submissions._tcp.fivejazz.com",
        33
    ));
    assert!(super::valid_dns_query_name("_imap._tcp.fivejazz.com", 33));
    assert!(super::valid_dns_query_name(
        "_submission._tcp.fivejazz.com",
        33
    ));
    assert!(super::valid_dns_query_name("fivejazz.com", 15));
    assert!(super::valid_dns_query_name("autodiscover.fivejazz.com", 5));

    // Restrict the allowed record types and service labels.
    assert!(!super::valid_dns_query_name(
        "_ua-auto-config.fivejazz.com",
        15
    ));
    assert!(!super::valid_dns_query_name("fivejazz.com", 16));
    assert!(!super::valid_dns_query_name("fivejazz.com", 33));
    assert!(!super::valid_dns_query_name(
        "_something._tcp.fivejazz.com",
        33
    ));
    assert!(!super::valid_dns_query_name("_imaps._tcp.fivejazz.com", 15));
    assert!(!super::valid_dns_query_name("_imaps._tcp.fivejazz.com", 99));

    // Do not ask the public DNS resolver to discover single-label hosts.
    assert!(!super::valid_dns_query_name("_imaps._tcp.localhost", 33));
    assert!(!super::valid_dns_query_name(
        "_ua-auto-config.localhost",
        16
    ));
    assert!(!super::valid_dns_query_name("localhost", 15));
    assert!(!super::valid_dns_query_name("autodiscover.localhost", 5));
    assert!(!super::valid_dns_query_name("_imaps._tcp.bad..example", 33));
}

#[test]
fn pacc_digest_uses_decoded_bytes_and_requires_valid_txt() {
    use aws_lc_rs::digest::{SHA256, digest};
    use base64::Engine as _;
    let expected = base64::engine::general_purpose::STANDARD
        .encode(digest(&SHA256, PACC_OAUTH.as_bytes()).as_ref());
    let correct = format!("\"v=UAAC1; a=sha256; d={expected}\"");
    assert!(super::pacc_digest_matches(
        PACC_OAUTH.as_bytes(),
        std::slice::from_ref(&correct)
    ));
    assert!(!super::pacc_digest_matches(
        b"changed",
        std::slice::from_ref(&correct)
    ));
    assert!(!super::pacc_digest_matches(PACC_OAUTH.as_bytes(), &[]));
    assert!(!super::pacc_digest_matches(
        PACC_OAUTH.as_bytes(),
        &[correct.replace("UAAC1", "UAAC2")]
    ));
    assert!(!super::pacc_digest_matches(
        PACC_OAUTH.as_bytes(),
        &[correct.replace("sha256", "sha1")]
    ));
}

#[test]
fn oauth_metadata_requires_exact_issuer_and_registration() {
    assert!(
        super::validate_public_oauth_metadata(VALID_OAUTH_METADATA, "https://mail.fivejazz.com")
            .is_ok()
    );
    assert!(
        super::validate_public_oauth_metadata(VALID_OAUTH_METADATA, "https://other.example.com")
            .is_err()
    );
    assert!(super::validate_public_oauth_metadata("{}", "https://mail.fivejazz.com").is_err());
    assert!(
        super::validate_public_oauth_metadata(
            &VALID_OAUTH_METADATA.replace(
                "https://mail.fivejazz.com/auth/register",
                "http://mail.fivejazz.com/auth/register"
            ),
            "https://mail.fivejazz.com"
        )
        .is_err()
    );
}

#[test]
fn oauth_metadata_rejects_missing_pkce_mail_scope_or_refresh() {
    for changed in [
        VALID_OAUTH_METADATA.replace("\"S256\"", "\"plain\""),
        VALID_OAUTH_METADATA.replace("urn:ietf:params:oauth:scope:mail", "openid"),
        VALID_OAUTH_METADATA.replace("\"refresh_token\"", "\"client_credentials\""),
    ] {
        assert!(
            super::validate_public_oauth_metadata(&changed, "https://mail.fivejazz.com").is_err()
        );
    }
}

#[test]
fn first_party_oauth_is_only_probed_for_matching_mail_hosts() {
    let mut config = super::parse_pacc("hi@fivejazz.com", PACC_OAUTH).unwrap();
    config.oauth_issuer = None;
    assert_eq!(
        super::first_party_oauth_candidate(&config).as_deref(),
        Some("https://mail.fivejazz.com")
    );
    config.smtp.host = "smtp.other.com".into();
    assert_eq!(super::first_party_oauth_candidate(&config), None);
    config.smtp.host = "mail.fivejazz.com".into();
    config.smtp.auth = "none".into();
    assert_eq!(super::first_party_oauth_candidate(&config), None);
}

#[test]
fn legacy_mozilla_xml_does_not_advertise_oauth_without_extra_evidence() {
    let xml = r#"<clientConfig><emailProvider id="fivejazz.com"><domain>fivejazz.com</domain>
            <incomingServer type="imap"><hostname>mail.fivejazz.com</hostname><port>993</port>
              <socketType>SSL</socketType><authentication>password-cleartext</authentication></incomingServer>
            <outgoingServer type="smtp"><hostname>mail.fivejazz.com</hostname><port>465</port>
              <socketType>SSL</socketType><authentication>password-cleartext</authentication></outgoingServer>
            </emailProvider></clientConfig>"#;
    let config = super::parse_autoconfig("hi@fivejazz.com", xml, "test").unwrap();
    assert_eq!(config.imap.auth, "password-cleartext");
    assert!(config.oauth_issuer.is_none());
}

#[test]
fn imap_starttls_only_xml_is_now_accepted() {
    let xml = r#"<clientConfig version="1.1"><emailProvider id="example.com">
            <domain>example.com</domain>
            <incomingServer type="imap"><hostname>imap.example.com</hostname>
                <port>143</port><socketType>STARTTLS</socketType>
                <authentication>password-cleartext</authentication><username>%EMAILADDRESS%</username></incomingServer>
            <outgoingServer type="smtp"><hostname>smtp.example.com</hostname>
                <port>587</port><socketType>STARTTLS</socketType>
                <authentication>none</authentication><username>%EMAILADDRESS%</username></outgoingServer>
            </emailProvider></clientConfig>"#;
    let proposal = parse_autoconfig("user@example.com", xml, "fixture").unwrap();
    assert!(!proposal.imap_implicit_tls());
    assert!(!proposal.smtp_implicit_tls());
    assert_eq!(proposal.smtp.auth, "none");
    let text = proposal.to_toml();
    assert!(text.contains("source = \"imap+starttls\""));
    assert!(text.contains("outgoing = \"smtp+none\""));
}

#[test]
fn noauth_imap_is_not_accepted_as_normal_mailbox() {
    let xml = r#"<clientConfig version="1.1"><emailProvider id="example.com">
            <domain>example.com</domain>
            <incomingServer type="imap"><hostname>imap.example.com</hostname>
                <port>143</port><socketType>STARTTLS</socketType>
                <authentication>none</authentication></incomingServer>
            <outgoingServer type="smtp"><hostname>smtp.example.com</hostname>
                <port>587</port><socketType>STARTTLS</socketType>
                <authentication>none</authentication></outgoingServer>
            </emailProvider></clientConfig>"#;
    assert!(parse_autoconfig("user@example.com", xml, "fixture").is_err());
}

#[test]
fn unencrypted_xml_endpoints_remain_rejected() {
    let xml = r#"<clientConfig version="1.1"><emailProvider id="example.com">
            <domain>example.com</domain>
            <incomingServer type="imap"><hostname>imap.example.com</hostname>
                <port>143</port><socketType>plain</socketType>
                <authentication>password-cleartext</authentication></incomingServer>
            <outgoingServer type="smtp"><hostname>smtp.example.com</hostname>
                <port>25</port><socketType>plain</socketType>
                <authentication>none</authentication></outgoingServer>
            </emailProvider></clientConfig>"#;
    assert!(parse_autoconfig("user@example.com", xml, "fixture").is_err());
}
#[test]
fn srv_parsing_ignores_invalid_and_prioritizes_valid_endpoints() {
    use super::srv_endpoint;
    let rows = vec![
        "x y 993 mail.example.org.".to_string(),
        "0 0 0 bad.example.org.".to_string(),
        "20 0 993 second.example.org.".to_string(),
        "10 0 1993 imap.example.org.".to_string(),
        "1 0 993 hostile@example.org.".to_string(),
    ];
    assert_eq!(srv_endpoint(&rows), Some(("imap.example.org".into(), 1993)));
    assert_eq!(srv_endpoint(&["0 0 0 .".into()]), None);
}

#[test]
fn mx_suggestion_requires_same_domain_mail_hostname() {
    use super::self_hosted_mx_suggestion;
    let ok = self_hosted_mx_suggestion("hi@fivejazz.com", &["mail.fivejazz.com".into()]).unwrap();
    assert_eq!(ok.imap.port, 993);
    assert_eq!(ok.smtp.port, 465);
    assert_eq!(ok.smtp.auth, "password-cleartext");
    assert!(ok.to_toml().contains("imap_host = \"mail.fivejazz.com\""));
    assert!(self_hosted_mx_suggestion("hi@fivejazz.com", &["evil.com".into()]).is_none());
    assert!(self_hosted_mx_suggestion("invalid", &["mail.fivejazz.com".into()]).is_none());
}

#[test]
fn dns_srv_suggestion_supports_submission_starttls_and_implicit() {
    use super::{SocketType, srv_suggestion};
    let input = ("imap.example.org".to_owned(), 993);
    let smtp = ("smtp.example.org".to_owned(), 587);
    let starttls = srv_suggestion(
        "hi@example.org",
        input.clone(),
        SocketType::Ssl,
        smtp.clone(),
        SocketType::StartTls,
    );
    assert!(!starttls.smtp_implicit_tls());
    assert!(starttls.to_toml().contains("outgoing = \"starttls\""));
    let tls = srv_suggestion(
        "hi@example.org",
        input,
        SocketType::Ssl,
        smtp,
        SocketType::Ssl,
    );
    assert!(tls.smtp_implicit_tls());
    assert!(tls.to_toml().contains("outgoing = \"smtps\""));
}

const SAMPLE: &str = r#"<?xml version="1.0"?>
    <clientConfig version="1.1"><emailProvider id="example.edu">
    <domain>example.edu</domain><displayName>University</displayName>
    <incomingServer type="imap"><hostname>imap.example.edu</hostname>
      <port>993</port><socketType>SSL</socketType><authentication>OAuth2</authentication>
      <username>%EMAILADDRESS%</username></incomingServer>
    <outgoingServer type="smtp"><hostname>smtp.example.edu</hostname>
      <port>587</port><socketType>STARTTLS</socketType><authentication>OAuth2</authentication>
      <username>f00851y@example.edu</username></outgoingServer>
    </emailProvider></clientConfig>"#;

#[test]
fn parses_secure_servers_and_distinct_smtp_login() {
    let found = parse_autoconfig("alias@example.edu", SAMPLE, "fixture").unwrap();
    assert_eq!(found.imap.username, "alias@example.edu");
    assert_eq!(found.smtp.username, "f00851y@example.edu");
    assert_eq!(found.smtp.port, 587);
    assert!(
        found
            .to_toml()
            .contains("smtp_username = \"f00851y@example.edu\"")
    );
    assert!(!found.to_toml().contains("client_id ="));
    assert_eq!(found.source, "fixture");

    // Generated output must load as a real account, not just look right.
    let temporary = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(temporary.path(), found.to_toml()).unwrap();
    let parsed = crate::config::Config::load(Some(temporary.path())).unwrap();
    let source = crate::backend::ImapSource::parse(&parsed.accounts[0].source).unwrap();
    let outgoing =
        crate::outgoing::SmtpSource::parse(parsed.accounts[0].outgoing.as_deref().unwrap())
            .unwrap();
    assert_eq!(source.username, "alias@example.edu");
    assert_eq!(outgoing.username, "f00851y@example.edu");
    assert_eq!(outgoing.port, 587);
}

#[test]
fn rejects_plaintext_servers_and_wrong_domain() {
    let insecure = SAMPLE.replace(
        "<socketType>STARTTLS</socketType>",
        "<socketType>plain</socketType>",
    );
    assert!(parse_autoconfig("alias@example.edu", &insecure, "test").is_err());
    assert!(parse_autoconfig("alias@elsewhere.edu", SAMPLE, "test").is_err());
}

#[test]
fn avoids_leaking_full_address_to_third_party_ispdb() {
    let urls = lookup_urls("test+tag@example.edu").unwrap();
    assert!(urls[0].0.as_str().contains("emailaddress="));
    assert!(urls[1].0.as_str().contains("emailaddress="));
    assert!(!urls[2].0.as_str().contains("test"));
    assert!(urls[2].0.as_str().ends_with("/example.edu"));
    assert!(lookup_urls("user@localhost").is_err());
    assert!(lookup_urls("user@127.0.0.1").is_err());
}

#[test]
fn microsoft_alias_login_round_trips_through_account_config() {
    let config = known_provider("alias@example.edu", "microsoft", "fixture")
        .unwrap()
        .with_login_username("login@example.edu")
        .unwrap();
    let toml = config.to_toml();
    assert!(toml.contains("email = \"alias@example.edu\""));
    assert!(toml.contains("imap_username = \"login@example.edu\""));
    assert!(toml.contains("smtp_username = \"login@example.edu\""));
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), toml).unwrap();
    let parsed = crate::config::Config::load(Some(file.path())).unwrap();
    let account = &parsed.accounts[0];
    assert_eq!(account.email.as_deref(), Some("alias@example.edu"));
    let outgoing =
        crate::outgoing::SmtpSource::parse(account.outgoing.as_deref().unwrap()).unwrap();
    assert_eq!(outgoing.username, "login@example.edu");
    assert!(
        config
            .clone()
            .with_login_username("unsafe\n@example.edu")
            .is_err()
    );
    let distinct = config
        .with_login_usernames(Some("imap@example.edu"), Some("smtp@example.edu"))
        .unwrap()
        .to_toml();
    assert!(distinct.contains("imap_username = \"imap@example.edu\""));
    assert!(distinct.contains("smtp_username = \"smtp@example.edu\""));
}

#[test]
fn explicit_microsoft_provider_suggests_thunderbird_servers_without_claiming_auth() {
    let found = known_provider("student@university.edu", "microsoft", "explicit").unwrap();
    let proposal = found.to_toml();
    assert!(proposal.contains("imap_host = \"outlook.office365.com\""));
    assert!(proposal.contains("smtp_host = \"smtp.office365.com\""));
    assert!(proposal.contains("smtp_port = 587"));
    assert!(proposal.contains("outgoing = \"starttls\""));
    assert!(!proposal.contains("client_id ="));
    assert!(known_provider("student@university.edu", "unrecognized", "explicit").is_err());
}

#[test]
fn mx_dns_fallback_handles_priority_and_ignores_irrelevant_answers() {
    let mx = parse_dns_answers(
        r#"{"Status":0,"Answer":[
            {"type":15,"data":"20 mx2.provider.example."},
            {"type":15,"data":"10 mx1.provider.example."},
            {"type":16,"data":"ignore-me"}] }"#,
        15,
    )
    .unwrap();
    assert_eq!(
        mx_hosts(&mx),
        ["mx1.provider.example", "mx2.provider.example"]
    );
    assert_eq!(
        mx_base_domain("mx1.provider.example").as_deref(),
        Some("provider.example")
    );
    assert_eq!(
        mx_base_domain("mx1.provider.co.uk").as_deref(),
        Some("provider.co.uk")
    );
    assert!(parse_dns_answers(r#"{"Status":3}"#, 15).is_err());
}

#[test]
fn two_provider_university_requires_explicit_selection() {
    let cnames = ["autodiscover.outlook.com".to_owned()];
    let google_mx = ["aspmx.l.google.com".to_owned()];
    assert!(provider_from_dns(&cnames, &google_mx).is_err());
    assert_eq!(provider_from_dns(&cnames, &[]).unwrap(), Some("microsoft"));
    assert_eq!(provider_from_dns(&[], &google_mx).unwrap(), Some("google"));
}

#[test]
fn mx_ispdb_accepts_mail_host_domain_without_accepting_unrelated_domain() {
    assert!(parse_autoconfig("user@campus.edu", SAMPLE, "mx-ispdb").is_err());
    assert!(
        parse_autoconfig_with_domain("user@campus.edu", SAMPLE, "mx-ispdb", Some("example.edu"))
            .is_ok()
    );
    assert!(
        parse_autoconfig_with_domain("user@campus.edu", SAMPLE, "mx-ispdb", Some("unrelated.org"))
            .is_err()
    );
}
#[test]
fn explicit_jmap_discovery_produces_credential_free_source() {
    let suggestion = super::jmap_suggestion("hi@fivejazz.com").unwrap();
    assert_eq!(suggestion.jmap_host.as_deref(), Some("mail.fivejazz.com"));
    let text = suggestion.to_toml();
    assert!(text.contains("source = \"jmaps://hi%40fivejazz.com@mail.fivejazz.com"));
    assert!(!text.contains("secret"));
    let parsed: crate::config::Config = toml::from_str(&text).unwrap();
    assert_eq!(parsed.accounts.len(), 1);
    assert!(crate::backend::JmapSource::supports(
        &parsed.accounts[0].source
    ));
}

#[test]
fn gmail_consumer_discovery_needs_no_network_and_preserves_tls() {
    for domain in ["gmail.com", "GMAIL.COM", "googlemail.com"] {
        let config = super::discover_with_provider(&format!("user@{domain}"), "auto").unwrap();
        assert_eq!(config.imap.host, "imap.gmail.com");
        assert_eq!(config.imap.port, 993);
        assert_eq!(config.imap.auth, "OAuth2");
        assert_eq!(config.smtp.host, "smtp.gmail.com");
        assert_eq!(config.smtp.port, 465);
        assert!(config.imap_implicit_tls());
        assert!(config.smtp_implicit_tls());
        assert!(config.jmap_host.is_none());
    }
}
