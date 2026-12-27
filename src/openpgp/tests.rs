use super::*;
use crate::model::{MessageId, OutgoingMessage};

fn policy() -> OpenPgpConfig {
    OpenPgpConfig {
        self_key: "A".repeat(40),
        recipients: BTreeMap::from([
            ("to@example.org".into(), "B".repeat(40)),
            ("cc@example.org".into(), "C".repeat(40)),
            ("hidden@example.org".into(), "D".repeat(40)),
        ]),
        sign: true,
        hide_recipient_ids: true,
        mode: EncryptionMode::Manual,
        prefer_encrypt: false,
        snapshot: None,
    }
}

fn message() -> OutgoingMessage {
    OutgoingMessage {
        from: "sender@example.org".into(),
        to: "to@example.org".into(),
        cc: "cc@example.org".into(),
        bcc: "hidden@example.org".into(),
        subject: "Visible subject".into(),
        body: "private body".into(),
        html_body: None,
        attachments: Vec::new(),
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        openpgp: Some(policy()),
    }
}

#[test]
fn covers_every_envelope_recipient_and_self() {
    let message = message();
    let email = crate::outgoing::build_outgoing(&message, &message.from).unwrap();
    let keys = policy().recipient_keys(email.envelope()).unwrap();
    assert_eq!(
        keys,
        BTreeSet::from([
            "A".repeat(40),
            "B".repeat(40),
            "C".repeat(40),
            "D".repeat(40)
        ])
    );
}

#[test]
fn missing_bcc_key_and_invalid_fingerprint_fail_before_transport() {
    let mut message = message();
    message
        .openpgp
        .as_mut()
        .unwrap()
        .recipients
        .remove("hidden@example.org");
    let error = crate::outgoing::prepare_wire(&message, &message.from)
        .err()
        .unwrap();
    assert!(error.to_string().contains("hidden@example.org"));
    message.openpgp = Some(policy());
    message.openpgp.as_mut().unwrap().self_key = "--output=/tmp/unsafe".into();
    assert!(crate::outgoing::validate_wire(&mut message, "sender@example.org").is_err());
}

#[test]
fn splits_mime_and_never_includes_bcc_in_outer_headers() {
    let raw = b"From: sender@example.org\r\nBcc: hidden@example.org\r\nSubject: subject\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed;\r\n boundary=secret-boundary\r\n\r\nprivate contents";
    let (outer, inner) = split_entity(raw).unwrap();
    assert!(!outer.windows(3).any(|w| w == b"Bcc"));
    assert!(!String::from_utf8_lossy(&outer).contains("private"));
    assert_eq!(
        inner,
        b"Content-Type: multipart/mixed;\r\n boundary=secret-boundary\r\n\r\nprivate contents"
    );
    let armor = b"-----BEGIN PGP MESSAGE-----\n\nTEST\n-----END PGP MESSAGE-----\n";
    let wire = wrap_armor(outer, armor).unwrap();
    let parsed = mail_parser::MessageParser::new().parse(&wire).unwrap();
    assert!(is_encrypted(&parsed));
    assert!(
        encrypted_payload(&parsed)
            .unwrap()
            .starts_with(b"-----BEGIN PGP MESSAGE-----")
    );
    let placeholder = crate::mail::parse_body_compact(MessageId("test".into()), &wire).unwrap();
    assert!(placeholder.openpgp);
    assert!(crate::cache::compact_body(&placeholder).is_none());
}

#[test]
fn encryption_policy_survives_queue_serialization_and_missing_policy_is_rejected() {
    let original = message();
    let json = serde_json::to_value(&original).unwrap();
    let loaded: OutgoingMessage = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(loaded, original);
    let mut missing = json;
    missing.as_object_mut().unwrap().remove("openpgp");
    assert!(serde_json::from_value::<OutgoingMessage>(missing).is_err());
    let mut plaintext = original.clone();
    plaintext.openpgp = None;
    let json = serde_json::to_value(&plaintext).unwrap();
    assert!(json["openpgp"].is_null());
    assert_eq!(
        serde_json::from_value::<OutgoingMessage>(json).unwrap(),
        plaintext
    );
    assert!(crate::outgoing::build_draft(&original, &original.from).is_err());
}

#[test]
fn rejects_malformed_openpgp_container_without_running_helper() {
    let raw = b"Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=x\r\n\r\n--x\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 2\r\n--x\r\nContent-Type: application/octet-stream\r\n\r\nciphertext\r\n--x--\r\n";
    let parsed = mail_parser::MessageParser::new().parse(raw).unwrap();
    assert!(is_encrypted(&parsed));
    assert!(encrypted_payload(&parsed).is_err());
    assert!(decrypt(raw).is_err());
}

/// Requires GnuPG and a working gpg-agent. Uses disposable keys and never
/// reads or modifies the user's actual keyring.
#[cfg(unix)]
#[test]
#[ignore = "requires GnuPG agent and creates disposable OpenPGP keys"]
fn real_gpg_signed_encrypted_round_trip() {
    let home = tempfile::tempdir().unwrap();
    struct KillAgent<'a>(&'a std::path::Path);
    impl Drop for KillAgent<'_> {
        fn drop(&mut self) {
            let _ = Command::new("gpgconf")
                .arg("--homedir")
                .arg(self.0)
                .args(["--kill", "gpg-agent"])
                .output();
        }
    }
    let _cleanup = KillAgent(home.path());
    let command = || {
        let mut command = gpg();
        command.arg("--homedir").arg(home.path());
        command
    };
    let generate = |identity: &str| {
        let mut cmd = command();
        cmd.args([
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-generate-key",
            identity,
            "default",
            "default",
            "1d",
        ]);
        let result = crate::process_safety::run(
            &mut cmd,
            None,
            1024 * 1024,
            1024 * 1024,
            Duration::from_secs(120),
        )
        .unwrap();
        assert!(result.status.success(), "test GPG key generation failed");
        let mut cmd = command();
        cmd.args(["--with-colons", "--list-keys", identity]);
        let result = crate::process_safety::run(
            &mut cmd,
            None,
            1024 * 1024,
            1024 * 1024,
            Duration::from_secs(30),
        )
        .unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .find(|line| line.starts_with("fpr:"))
            .unwrap()
            .split(':')
            .nth(9)
            .unwrap()
            .to_owned()
    };
    let own = generate("Jerc Test Sender <sender@example.org>");
    let recipient = generate("Jerc Test Recipient <to@example.org>");
    let hidden = generate("Jerc Test Hidden <hidden@example.org>");
    let mut original = message();
    original.cc.clear();
    original.attachments.push(crate::model::OutgoingAttachment {
        filename: "private.bin".into(),
        content_type: "application/octet-stream".into(),
        data: vec![0, 1, 2, 3],
    });
    original.openpgp = Some(OpenPgpConfig {
        self_key: own,
        recipients: BTreeMap::from([
            ("to@example.org".into(), recipient),
            ("hidden@example.org".into(), hidden),
        ]),
        sign: true,
        hide_recipient_ids: true,
        mode: EncryptionMode::Manual,
        prefer_encrypt: false,
        snapshot: None,
    });
    let email = crate::outgoing::build_outgoing(&original, &original.from).unwrap();
    let wire = encrypt_with(
        &email.formatted(),
        email.envelope(),
        original.openpgp.as_ref().unwrap(),
        &mut command(),
    )
    .unwrap();
    let outer = String::from_utf8(wire.clone()).unwrap();
    assert!(!outer.contains("private body"));
    assert!(!outer.contains("private.bin"));
    assert!(!outer.contains("hidden@example.org"));
    let inner = decrypt_with(&wire, &mut command()).unwrap().unwrap();
    let body = crate::mail::parse_body_compact(MessageId("test".into()), &inner).unwrap();
    assert!(body.display_text(false).contains("private body"));
    let files = crate::mail::extract_attachments(&inner).unwrap();
    assert_eq!(files[0].filename, "private.bin");
    assert_eq!(files[0].data, [0, 1, 2, 3]);
}

#[test]
fn anonymous_recipient_exit_requires_verified_decryption() {
    let status = "[GNUPG:] ENC_TO 0000000000000000 18 0\n\
        [GNUPG:] DECRYPTION_KEY test test u\n\
        [GNUPG:] NO_SECKEY 0000000000000000\n\
        [GNUPG:] DECRYPTION_OKAY\n\
        [GNUPG:] GOODMDC\n\
        [GNUPG:] END_DECRYPTION\n\
        [GNUPG:] FAILURE gpg-exit 33554433\n";
    assert!(decryption_status_ok(false, Some(2), status));
    assert!(!decryption_status_ok(false, None, status));
    for code in [
        "GOODMDC",
        "DECRYPTION_OKAY",
        "END_DECRYPTION",
        "NO_SECKEY",
        "DECRYPTION_KEY",
    ] {
        assert!(!decryption_status_ok(
            false,
            Some(2),
            &status.replace(code, "REMOVED")
        ));
    }
    for code in [
        "BADMDC",
        "ERRMDC",
        "BADSIG",
        "ERRSIG",
        "ERROR",
        "DECRYPTION_FAILED",
    ] {
        assert!(!decryption_status_ok(
            false,
            Some(2),
            &format!("{status}[GNUPG:] {code}\n")
        ));
    }
    assert!(!decryption_status_ok(
        false,
        Some(2),
        &status.replace("NO_SECKEY 0000000000000000", "NO_SECKEY 1234567890123456")
    ));
    assert!(!decryption_status_ok(
        false,
        Some(2),
        &status.replace("gpg-exit 33554433", "decrypt 33554433")
    ));
}

#[test]
fn signature_status_uses_primary_fingerprint_and_never_claims_identity() {
    let primary = "A".repeat(40);
    let sub = "B".repeat(40);
    let status = format!("[GNUPG:] VALIDSIG {sub} 2024-01-01 1 0 4 0 22 10 00 {primary}");
    assert_eq!(signature_from_status(&status), Signature::Valid(primary));
    assert_eq!(signature_from_status(""), Signature::Unsigned);
    assert_eq!(
        signature_from_status(&format!("{status}\n{status}")),
        Signature::Unavailable
    );
}

#[test]
fn gossip_never_appears_in_outer_encrypted_headers() {
    let raw = b"From: alice@example.org\r\nTo: bob@example.org\r\nAutocrypt-Gossip: addr=bob@example.org;\r\n keydata=example\r\nContent-Type: text/plain\r\n\r\nBody";
    let (outer, inner) = split_entity(raw).unwrap();
    assert!(
        !String::from_utf8(outer)
            .unwrap()
            .contains("Autocrypt-Gossip")
    );
    assert!(
        String::from_utf8(inner)
            .unwrap()
            .contains("Autocrypt-Gossip")
    );
}

#[test]
fn recipient_id_hiding_is_private_by_default_and_configurable() {
    let default: OpenPgpConfig = toml::from_str("").unwrap();
    assert!(default.hide_recipient_ids);
    let compatible: OpenPgpConfig = toml::from_str("hide_recipient_ids = false").unwrap();
    assert!(!compatible.hide_recipient_ids);
    let encoded = serde_json::to_string(&compatible).unwrap();
    assert!(!serde_json::from_str::<OpenPgpConfig>(&encoded).unwrap().hide_recipient_ids);
}

#[test]
fn visible_recipient_ids_do_not_leak_bcc() {
    let mut message = message();
    message.openpgp.as_mut().unwrap().hide_recipient_ids = false;
    assert!(crate::outgoing::validate_wire(&mut message, "sender@example.org").is_err());
    assert!(crate::outgoing::prepare_wire(&message, "sender@example.org").is_err());
}
