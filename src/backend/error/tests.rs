use super::*;
#[test]
fn explicit_classification_wins_over_context() {
    let error =
        anyhow::Error::new(BackendError::http("JMAP API", 403)).context("connection reset");
    assert_eq!(classify(&error), ErrorKind::PermissionDenied);
    assert!(!classify(&error).is_connection_failure());
}
#[test]
fn transport_errors_are_typed_and_redacted() {
    let error = ureq::Error::Io(io::Error::new(
        io::ErrorKind::ConnectionReset,
        "secret-token",
    ));
    let safe = BackendError::transport("JMAP API", &error);
    assert_eq!(safe.kind, ErrorKind::Offline);
    assert!(!safe.to_string().contains("secret-token"));
    assert_eq!(
        BackendError::http("JMAP API", 429).kind,
        ErrorKind::RateLimited
    );
}
#[test]
fn oauth_classification_never_implies_safe_retry_from_substring() {
    assert_eq!(
        legacy_kind("OAuth token request failed (network/TLS error)"),
        ErrorKind::PreSmtpOAuth
    );
    assert_ne!(
        legacy_kind("SMTP DATA: OAuth token request failed (network/TLS error)"),
        ErrorKind::PreSmtpOAuth
    );
}
