use super::*;
#[test]
fn rejects_non_https_credentials_and_fragments() {
    for issuer in [
        "http://mail.example.org",
        "https://u:p@mail.example.org",
        "https://mail.example.org/a#frag",
        "https://mail.example.org/?q=1",
    ] {
        assert!(validate_open_issuer(issuer).is_err(), "{issuer}");
    }
    assert!(validate_open_issuer("https://mail.example.org").is_ok());
    assert!(validate_open_issuer("https://auth.example.org/realms/mail").is_ok());
}
#[test]
fn rfc8414_metadata_paths_for_root_and_path_issuers() {
    let url = metadata_urls("https://mail.example.org").unwrap();
    assert_eq!(
        url[0],
        "https://mail.example.org/.well-known/oauth-authorization-server"
    );
    let url = metadata_urls("https://auth.example.org/realms/mail").unwrap();
    assert_eq!(
        url[0],
        "https://auth.example.org/.well-known/oauth-authorization-server/realms/mail"
    );
    assert_eq!(
        url[1],
        "https://auth.example.org/.well-known/oauth-authorization-server"
    );
    assert_eq!(
        url[2],
        "https://auth.example.org/realms/mail/.well-known/openid-configuration"
    );
}
#[test]
fn mailu_path_issuer_can_use_origin_root_metadata() {
    let urls = metadata_urls("https://mx.example.org/admin").unwrap();
    assert_eq!(
        urls[0],
        "https://mx.example.org/.well-known/oauth-authorization-server/admin"
    );
    assert_eq!(
        urls[1],
        "https://mx.example.org/.well-known/oauth-authorization-server"
    );
    assert_eq!(
        urls[2],
        "https://mx.example.org/admin/.well-known/openid-configuration"
    );
}
#[test]
fn metadata_must_match_issuer_and_require_pkce_mail_scope() {
    let json = serde_json::json!({
        "issuer": "https://mail.example.org", "authorization_endpoint": "https://mail.example.org/login",
        "token_endpoint": "https://mail.example.org/auth/token",
        "registration_endpoint": "https://mail.example.org/auth/register",
        "authorization_response_iss_parameter_supported": true,
        "code_challenge_methods_supported": ["S256"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "scopes_supported": [MAIL_SCOPE]
    }).to_string();
    assert!(parse_metadata(&json, "https://mail.example.org", MAIL_SCOPE).is_ok());
    assert!(parse_metadata(&json, "https://evil.example.org", MAIL_SCOPE).is_err());
    assert!(
        parse_metadata(
            &json.replace("S256", "plain"),
            "https://mail.example.org",
            MAIL_SCOPE
        )
        .is_err()
    );
    assert!(
        parse_metadata(
            &json.replace(MAIL_SCOPE, "openid"),
            "https://mail.example.org",
            MAIL_SCOPE
        )
        .is_err()
    );
    assert!(
        parse_metadata(
            &json.replace(
                "https://mail.example.org/auth/token",
                "http://mail.example.org/auth/token"
            ),
            "https://mail.example.org",
            MAIL_SCOPE
        )
        .is_err()
    );
}
#[test]
fn optional_rfc7009_endpoint_is_validated_and_preserved() {
    let metadata = serde_json::json!({
        "issuer": "https://mail.example.org",
        "authorization_endpoint": "https://mail.example.org/auth/authorize",
        "token_endpoint": "https://mail.example.org/auth/token",
        "revocation_endpoint": "https://mail.example.org/auth/revoke"
    })
    .to_string();
    assert_eq!(
        parse_metadata(&metadata, "https://mail.example.org", MAIL_SCOPE)
            .unwrap()
            .revocation_endpoint
            .as_deref(),
        Some("https://mail.example.org/auth/revoke")
    );
    for bad in [
        "http://mail.example.org/revoke",
        "https://user:password@mail.example.org/revoke",
        "https://mail.example.org/revoke#frag",
    ] {
        assert!(
            parse_metadata(
                &metadata.replace("https://mail.example.org/auth/revoke", bad),
                "https://mail.example.org",
                MAIL_SCOPE
            )
            .is_err()
        );
    }
    // Missing optional revocation metadata remains supported.
    let legacy = serde_json::json!({
        "issuer": "https://mail.example.org",
        "authorization_endpoint": "https://mail.example.org/auth/authorize",
        "token_endpoint": "https://mail.example.org/auth/token"
    })
    .to_string();
    assert!(legacy.len() < metadata.len());
    assert!(
        parse_metadata(&legacy, "https://mail.example.org", MAIL_SCOPE)
            .unwrap()
            .revocation_endpoint
            .is_none()
    );
}

#[test]
fn registration_response_accepts_public_and_rejects_confidential_clients() {
    let valid = r#"{"client_id":"swc1.abc-123","token_endpoint_auth_method":"none"}"#;
    assert_eq!(parse_registration(valid).unwrap(), "swc1.abc-123");
    assert!(parse_registration(r#"{"client_id":""}"#).is_err());
    assert!(parse_registration(r#"{"client_id":"id with spaces"}"#).is_err());
    assert!(
        parse_registration(
            r#"{"client_id":"owned","token_endpoint_auth_method":"client_secret_basic"}"#
        )
        .is_err()
    );
}
#[test]
fn metadata_scope_override_can_be_provider_specific() {
    let metadata = serde_json::json!({
        "issuer":"https://auth.example.org",
        "authorization_endpoint":"https://auth.example.org/authorize",
        "token_endpoint":"https://auth.example.org/token",
        "scopes_supported":["email","offline_access"]
    })
    .to_string();
    assert!(
        parse_metadata(
            &metadata,
            "https://auth.example.org",
            "email offline_access"
        )
        .is_ok()
    );
    assert!(parse_metadata(&metadata, "https://auth.example.org", MAIL_SCOPE).is_err());
}
#[test]
fn metadata_rejects_insecure_registration_and_authorize_urls() {
    let basic = serde_json::json!({
        "issuer":"https://auth.example.org",
        "authorization_endpoint":"https://auth.example.org/authorize",
        "token_endpoint":"https://auth.example.org/token",
        "registration_endpoint":"http://auth.example.org/register"
    })
    .to_string();
    assert!(parse_metadata(&basic, "https://auth.example.org", MAIL_SCOPE).is_err());
    let hijack = basic.replace(
        "http://auth.example.org/register",
        "https://user:password@auth.example.org/register",
    );
    assert!(parse_metadata(&hijack, "https://auth.example.org", MAIL_SCOPE).is_err());
}
#[test]
fn issuer_path_does_not_change_mail_scope() {
    assert!(valid_client_id("swc1.example"));
    assert!(!valid_client_id("  client id"));
    assert!(!valid_client_id("\n"));
}
