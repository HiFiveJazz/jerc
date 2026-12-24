use super::*;
#[test]
fn accepts_absolute_sendmail_and_url_forms() {
    assert!(
        SendmailSender::from_outgoing("smtps://x@smtp.example.com")
            .unwrap()
            .is_none()
    );
    assert!(SendmailSender::from_outgoing("sendmail://wrong-host/usr/sbin/sendmail").is_err());
    assert!(SendmailSender::from_outgoing("sendmail:///tmp/nonexistent-jerc-binary").is_err());
}
#[cfg(unix)]
#[test]
fn sendmail_uses_envelope_recipients_including_bcc_without_header_leak() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let executable = temp.path().join("fake-sendmail");
    let args_path = temp.path().join("args");
    let data_path = temp.path().join("message");
    let script = format!(
        "#!/bin/sh\nprintf '%s\n' \"$@\" > '{}'\ncat > '{}'\n",
        args_path.display(),
        data_path.display()
    );
    std::fs::write(&executable, script).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut sender = SendmailSender::from_outgoing(executable.to_str().unwrap())
        .unwrap()
        .unwrap();
    let message = OutgoingMessage {
        from: "Sender <sender@example.org>".into(),
        to: "Visible <to@example.org>".into(),
        cc: String::new(),
        bcc: "hidden@example.org".into(),
        subject: "Test".into(),
        body: "Hello".into(),
        html_body: None,
        attachments: Vec::new(),
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        forwarded_raw: None,
        openpgp: None,
    };
    let receipt = sender.send(&message).unwrap();
    let args = std::fs::read_to_string(args_path).unwrap();
    assert!(args.contains("-i"));
    assert!(args.contains("--"));
    assert!(args.contains("hidden@example.org"));
    assert!(args.contains("to@example.org"));
    let submitted = std::fs::read(data_path).unwrap();
    assert_eq!(submitted, receipt.raw_message);
    let body = String::from_utf8_lossy(&submitted);
    assert!(!body.contains("hidden@example.org"));
}
