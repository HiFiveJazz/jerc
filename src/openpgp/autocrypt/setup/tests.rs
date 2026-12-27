use super::*;

const ALICE: &str = "alice@example.org";

fn test_armor() -> String {
    // structurally valid framing, not valid encrypted data
    let bytes = [
        0xc3, 13, 4, 9, 3, 8, 0, 0, 0, 0, 0, 0, 0, 0, 96, 0xd2, 2, 1, 42,
    ];
    format!(
        "{MESSAGE_BEGIN}\n\n{}\n{MESSAGE_END}\n",
        STANDARD.encode(bytes)
    )
}

#[test]
fn setup_code_has_nine_groups_of_four_digits() {
    let code = setup_code().unwrap();
    assert_eq!(code.len(), 44);
    assert_eq!(code.split('-').count(), 9);
    assert!(
        code.split('-')
            .all(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_digit()))
    );
    assert_ne!(code, setup_code().unwrap());
}

#[test]
fn setup_requires_symmetric_integrity_protected_packets() {
    assert!(symmetric_only(&test_armor()).is_ok());
    let public_key = format!(
        "{MESSAGE_BEGIN}\n\n{}\n{MESSAGE_END}",
        STANDARD.encode([0xc1, 1, 1, 0xd2, 2, 1, 42])
    );
    assert!(symmetric_only(&public_key).is_err());
    assert!(
        armor_block(
            test_armor().replace(MESSAGE_END, "").as_bytes(),
            MESSAGE_BEGIN,
            MESSAGE_END
        )
        .is_err()
    );
    assert!(packets(&[0xd2, 224, 1, 1, 42]).is_some()); // partial length
    assert!(packets(&[0xd2, 255, 255, 255, 255, 255]).is_none());
}

#[test]
fn standard_setup_mime_is_self_addressed_and_rejects_tampering() {
    let message = setup_message(ALICE, test_armor().as_bytes());
    let wire = crate::outgoing::build_outgoing(&message, ALICE)
        .unwrap()
        .formatted();
    let payload = setup_payload(ALICE, &wire).unwrap();
    assert!(
        std::str::from_utf8(&payload)
            .unwrap()
            .starts_with(MESSAGE_BEGIN)
    );
    assert!(setup_payload("bob@example.org", &wire).is_err());
    let mut invalid = message.clone();
    invalid.cc = "bob@example.org".into();
    let wire = crate::outgoing::build_outgoing(&invalid, ALICE)
        .unwrap()
        .formatted();
    assert!(setup_payload(ALICE, &wire).is_err());
    assert!(setup_payload(ALICE, b"Autocrypt-Setup-Message: v1\r\n\r\nfake").is_err());
}

#[test]
fn setup_code_not_transmitted_or_accepted_as_multiple_lines() {
    assert!(code_input("abc\nxyz", b"message").is_err());
    let message = setup_message(ALICE, test_armor().as_bytes());
    assert!(message.openpgp.is_none());
    assert!(message.body.contains("separate"));
    assert_eq!(
        message.custom_headers,
        vec![("Autocrypt-Setup-Message".to_owned(), "v1".to_owned())]
    );
}

// Independent protocol test vector: encrypted example in
// https://docs.autocrypt.org/level1.html#example-setup-message
// The public demonstration code/key is not a live user's credential.
const SPEC_SETUP: &str = concat!(
    "-----BEGIN PGP MESSAGE-----\n",
    "Passphrase-Format: numeric9x4\nPassphrase-Begin: 17\n\n",
    "jA0EBwMCFAxADoCdzeX/0ukBlqI5+pfpKb751qd/7nLNbkpy3gVcaf1QwRPZYt40\n",
    "Ynp08UqRQ2g48ZlnzHLSwlTGOPTuv2Jt8ka+pgZ45xzvJSG2gau03xP4VsC271kR\n",
    "VmCjdb0Y6Rk96mAwfGzrkbaRQ9Z7fIoL866GOv6h9neiVIkp+JYlTV6ISD0ZQJ4Q\n",
    "I6dOQkB/TWZyVjtiJDOQHdfNWliA6NtqaLq19wlu9L5xXjuNpY95KwR8EJXWe0+o\n",
    "Y3d2U/KxOAkXKghP2Qg1GtlPVeGC5T4p03TGI6pzKT+kHX6Rrm9wK6sM9aTquMmF\n",
    "Vok84Jg1DFnwivWC2RILR81rXi7k/+Y6MUbveFgJ9cQduqpxnmD7TjOblYu7M6zp\n",
    "YGAUxh8DRKlIMn2QsA++DBYQ6ACZvwuY8qTDLkqPDo4WqM313dsMJbyGjDdVE7EM\n",
    "PESS+RlABETpZXz8g/ycr6DIUNdlbPcmYlsBfHWDOuR2GFFTwmlv5slWS39dJv38\n",
    "E0eIe1CwdxI801Se7t7dUUS/ZF8wb6GlmxOcqGbF8eko1Z0S64IAm7/h13MRQCxI\n",
    "geQnHfGYVJ2FOimoCMEKwfa9x++RFTDW0u7spDC2uWvK/1viV8OfRppFhLr/kmKb\n",
    "18lWXuAz80DAjUDUsVqEq2MvJBJGoCJUEyjuRsLkHYRM5jYk4v50LyyR0Om73nWF\n",
    "nZBqmqNzdr7Xb9PHHdFhnEc0VvoYbrcM0RVYcEMW3YbmejM891j1d6Iv+/n/qND/\n",
    "NdebGrfWJMmFLf/iEkzTZ3/v5inW9LpWoRc94ioCjJTaEo8Rib6ARRFaJVIsmNXi\n",
    "YicFGO98D+zX+a2t9Yz6IpPajVslnOp6ScpmXgts/2XWD7oE+JgxSAqo/dLVsHgP\n",
    "Ufo=\n=pulM\n-----END PGP MESSAGE-----\n",
);

#[test]
fn independent_spec_setup_packet_vector() {
    symmetric_only(SPEC_SETUP).unwrap();
    let wrapped = format!("<html><pre>{SPEC_SETUP}</pre></html>");
    assert_eq!(
        armor_block(wrapped.as_bytes(), MESSAGE_BEGIN, MESSAGE_END).unwrap(),
        SPEC_SETUP.trim_end()
    );
}

#[test]
#[ignore = "requires a working GnuPG agent; uses public specification fixture only"]
fn independent_spec_setup_decryption() {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = gpg();
    cmd.arg("--homedir").arg(home.path()).args([
        "--no-symkey-cache",
        "--pinentry-mode",
        "loopback",
        "--passphrase-fd",
        "0",
        "--decrypt",
    ]);
    let input = code_input(
        "1742-0185-6197-1303-7016-8412-3581-4441-0597",
        SPEC_SETUP.as_bytes(),
    )
    .unwrap();
    let output = crate::process_safety::run(
        &mut cmd,
        Some(&input),
        SETUP_LIMIT,
        SETUP_LIMIT,
        Duration::from_secs(60),
    );
    let _ = std::process::Command::new("gpgconf")
        .arg("--homedir")
        .arg(home.path())
        .args(["--kill", "all"])
        .output();
    let output = output.unwrap();
    assert!(output.status.success());
    let secret = armor_block(&output.stdout, KEY_BEGIN, KEY_END).unwrap();
    assert!(secret.contains("Autocrypt-Prefer-Encrypt: mutual"));
    secret_profile(secret).unwrap();
}
