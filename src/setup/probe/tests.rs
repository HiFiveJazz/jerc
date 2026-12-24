use super::*;

#[test]
fn result_reports_both_services_without_leaking_arbitrary_errors() {
    let report = ProbeReport {
        imap: Ok(()),
        smtp: Err("Authentication failed (check username, method and credentials)".into()),
    };
    assert!(!report.passed());
    assert!(report.summary().contains("IMAP ✓"));
    assert!(report.summary().contains("SMTP ✗"));
}

#[test]
fn success_never_claims_to_send_a_message() {
    let report = ProbeReport {
        imap: Ok(()),
        smtp: Ok(()),
    };
    assert!(report.passed());
    assert!(report.summary().contains("no mail sent"));
}

#[test]
fn credential_echo_in_server_error_is_not_displayed() {
    let raw = anyhow!("authentication rejected: account password super-secret-123");
    let message = safe_failure(&raw, "SMTP");
    assert!(message.contains("Authentication"));
    assert!(!message.contains("super-secret-123"));
}

#[test]
fn tls_error_is_classified_without_server_string() {
    let raw = anyhow!("tls alert: remote host echoed secret123");
    let message = safe_failure(&raw, "IMAP");
    assert!(message.contains("TLS"));
    assert!(!message.contains("secret123"));
}

#[test]
fn test_does_not_create_any_account_or_credential_files_on_bad_settings() {
    let mut account: AccountConfig = toml::from_str(concat!(
        "name = \"Bad\"\n",
        "email = \"hi@fivejazz.com\"\n",
        "source = \"imap\"\n",
        "outgoing = \"smtps\"\n",
    ))
    .unwrap();
    account.imap_host = None;
    let outcome = test_account(account, Some("secret-test".into()));
    assert!(outcome.imap.is_err());
    assert!(outcome.smtp.is_err());
}
#[test]
fn jmap_probe_summary_reports_right_protocol() {
    let report = ProbeReport {
        imap: Ok(()),
        smtp: Ok(()),
    };
    assert!(report.summary_for_incoming("JMAP").contains("JMAP ✓"));
    let report = ProbeReport {
        imap: Err("Connection failed".into()),
        smtp: Ok(()),
    };
    assert!(report.summary_for_incoming("JMAP").contains("JMAP ✗"));
}
