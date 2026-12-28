use super::*;
use crate::openpgp::EncryptionMode;

const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";
const CAROL: &str = "carol@example.org";

fn config() -> OpenPgpConfig {
    OpenPgpConfig {
        mode: EncryptionMode::Automatic,
        self_key: String::new(),
        prefer_encrypt: true,
        recipients: BTreeMap::new(),
        sign: true,
        hide_recipient_ids: true,
        snapshot: None,
    }
}

fn peer(key: char) -> Peer {
    Peer {
        fingerprint: key.to_string().repeat(40),
        last_seen: 10,
        header_date: 10,
        mutual: true,
        ..Peer::default()
    }
}

fn decide(config: &OpenPgpConfig, state: &State, recipients: &[&str]) -> Result<Plan> {
    plan_for(
        config,
        state,
        ALICE,
        &recipients
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>(),
    )
}

#[test]
fn secret_listing_only_recovers_primary_fingerprints() {
    let first = "A".repeat(40);
    let second = "B".repeat(40);
    let sub = "C".repeat(40);
    let listing = format!("sec:\nfpr:::::::::{first}:\nuid:\nssb:\nfpr:::::::::{sub}:\nsec:\nfpr:::::::::{second}:\n");
    assert_eq!(secret_primary_fingerprints(&listing).unwrap(), vec![first, second]);
    assert!(missing_secret_key("[GNUPG:] ERROR keylist.getkey 17"));
    assert!(!missing_secret_key("[GNUPG:] ERROR keylist.getkey 9"));
    assert!(!missing_secret_key("[GNUPG:] ERROR keylist.getkey 33554509"));
}

#[test]
fn first_contact_is_plaintext_then_mutual_exchange_encrypts() {
    let mut state = State::default();
    assert!(!decide(&config(), &state, &[BOB]).unwrap().encrypted());
    state.peers.insert(BOB.into(), peer('B'));
    let plan = decide(&config(), &state, &[BOB]).unwrap();
    assert_eq!(plan.keys.unwrap()[BOB], "B".repeat(40));
    assert!(
        !decide(&config(), &state, &[BOB, CAROL])
            .unwrap()
            .encrypted()
    );
    let mut config = config();
    config.prefer_encrypt = false;
    assert!(!decide(&config, &state, &[BOB]).unwrap().encrypted());
    config.mode = EncryptionMode::Required;
    assert!(decide(&config, &state, &[BOB]).unwrap().encrypted());
    assert!(decide(&config, &state, &[BOB, CAROL]).is_err());
}

#[test]
fn unknown_bcc_never_downgrades_verified_or_previously_encrypted_mail() {
    let mut state = State::default();
    let mut bob = peer('B');
    bob.protected = true;
    bob.mutual = false;
    bob.last_seen += FRESHNESS + 1;
    state.peers.insert(BOB.into(), bob);
    assert!(decide(&config(), &state, &[BOB]).unwrap().encrypted());
    assert!(decide(&config(), &state, &[BOB, CAROL]).is_err());
    state.peers.get_mut(BOB).unwrap().protected = false;
    let mut config = config();
    config.recipients.insert(BOB.into(), "C".repeat(40));
    assert!(decide(&config, &state, &[BOB, CAROL]).is_err());
    assert_eq!(
        decide(&config, &state, &[BOB]).unwrap().keys.unwrap()[BOB],
        "C".repeat(40)
    );
}

#[test]
fn stale_and_conflicting_keys_are_not_silently_recommended_or_replaced() {
    let mut state = State::default();
    let mut bob = peer('B');
    bob.last_seen += FRESHNESS + 1;
    state.peers.insert(BOB.into(), bob);
    assert!(!decide(&config(), &state, &[BOB]).unwrap().encrypted());
    state.peers.get_mut(BOB).unwrap().conflict = true;
    assert!(decide(&config(), &state, &[BOB]).is_err());
    let mut config = config();
    config.recipients.insert(BOB.into(), "D".repeat(40));
    assert_eq!(
        decide(&config, &state, &[BOB]).unwrap().keys.unwrap()[BOB],
        "D".repeat(40)
    );
}

#[test]
fn queued_wire_requires_the_reviewed_decision_and_fingerprints() {
    let mut state = State::default();
    state.peers.insert(BOB.into(), peer('B'));
    let mut config = config();
    config.snapshot = Some(decide(&config, &state, &[BOB]).unwrap());
    let serialized = serde_json::to_vec(&config).unwrap();
    let config: OpenPgpConfig = serde_json::from_slice(&serialized).unwrap();
    assert!(checked_plan(&config, decide(&config, &state, &[BOB]).unwrap()).is_ok());
    state.peers.get_mut(BOB).unwrap().fingerprint = "C".repeat(40);
    assert!(checked_plan(&config, decide(&config, &state, &[BOB]).unwrap()).is_err());
    state.peers.clear();
    assert!(checked_plan(&config, decide(&config, &state, &[BOB]).unwrap()).is_err());
}

fn dummy_public() -> Vec<u8> {
    [6, 13, 2, 14, 2]
        .into_iter()
        .flat_map(|tag| [0xc0 | tag, 1, 42])
        .collect()
}

#[test]
fn headers_fold_and_bind_to_exact_from() {
    let data = dummy_public();
    let mut raw = header(BOB, &data, true);
    raw.extend_from_slice(b"From: bob@example.org\r\nSubject: test\r\n\r\nAutocrypt: fake");
    let fields = headers(&raw).unwrap();
    assert_eq!(fields.len(), 3);
    let ad = parse_header(&fields[0].1, BOB).unwrap();
    assert_eq!(ad.data, data);
    assert!(ad.mutual);
    assert!(parse_header(&fields[0].1, CAROL).is_none());
    let key = STANDARD.encode(&data);
    assert!(parse_header(&format!("addr={BOB}; keydata={key}; unsupported=1"), BOB).is_none());
    assert!(parse_header(&format!("addr={BOB}; addr={BOB}; keydata={key}"), BOB).is_none());
    assert!(parse_header(&format!("addr={BOB}; keydata={key}; _future=1"), BOB).is_some());
    assert!(headers(b"From: bob@example.org\n\nbody").is_some());
}

#[test]
fn reject_secret_extra_truncated_and_partial_packets() {
    let mut data = dummy_public();
    assert!(public_packets(&data));
    data[0] = 0xc5;
    assert!(!public_packets(&data));
    let mut data = dummy_public();
    data.push(0xc6);
    assert!(!public_packets(&data));
    let mut data = dummy_public();
    data.pop();
    assert!(!public_packets(&data));
    let mut data = dummy_public();
    data[1] = 224;
    assert!(!public_packets(&data));
}

#[test]
fn private_peer_state_round_trip_is_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("autocrypt").join("peer.json");
    let guard = state_lock(&path).unwrap();
    assert_eq!(read_state(&path).unwrap(), State::default());
    let mut state = State::default();
    state.peers.insert(BOB.into(), peer('B'));
    write_state(&path, &state).unwrap();
    assert_eq!(read_state(&path).unwrap(), state);
    drop(guard);
}

#[test]
fn default_openpgp_mode_is_strict() {
    let config: OpenPgpConfig = serde_json::from_str(&format!(
        r#"{{"self_key":"{}","recipients":{{}},"sign":true}}"#,
        "A".repeat(40)
    ))
    .unwrap();
    assert_eq!(config.mode, EncryptionMode::Manual);
    assert!(config.requires_encryption());
    assert!(!config.autocrypt_enabled());
}

// Three isolated subprocesses, two independent GnuPG keyrings. Avoid global
// environment mutation or any access to real keys or account data.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a working GnuPG agent and creates disposable keys"]
fn real_autocrypt_exchange() {
    use std::{os::unix::fs::DirBuilderExt, process::Command};
    fn message(from: &str, to: &str) -> (Vec<u8>, lettre::address::Envelope) {
        let mail = lettre::Message::builder()
            .from(from.parse().unwrap())
            .to(to.parse().unwrap())
            .subject("Autocrypt integration test")
            .singlepart(lettre::message::SinglePart::plain(
                "private test body".to_owned(),
            ))
            .unwrap();
        (mail.formatted(), mail.envelope().clone())
    }
    if let Some(stage) = std::env::var_os("JERC_AUTOCRYPT_TEST_STAGE") {
        let root = PathBuf::from(std::env::var_os("JERC_AUTOCRYPT_TEST_ROOT").unwrap());
        let config = config();
        match stage.to_str().unwrap() {
            "alice-first" => {
                let (raw, envelope) = message(ALICE, BOB);
                assert!(!plan(&config, &envelope).unwrap().encrypted());
                let wire = prepare(&raw, &envelope, &config).unwrap();
                assert!(super::super::decrypt(&wire).unwrap().is_none());
                fs::write(root.join("alice.eml"), wire).unwrap();
            }
            "alice-recover" => {
                let path = state_path(ALICE).unwrap();
                let key = read_state(&path).unwrap().own.unwrap();
                fs::remove_file(&path).unwrap();
                let (raw, envelope) = message(ALICE, BOB);
                let wire = prepare(&raw, &envelope, &config).unwrap();
                assert!(super::super::decrypt(&wire).unwrap().is_none());
                assert_eq!(read_state(&path).unwrap().own.as_deref(), Some(key.as_str()));
            }
            "bob-reply" => {
                observe(BOB, &fs::read(root.join("alice.eml")).unwrap()).unwrap();
                let (raw, envelope) = message(BOB, ALICE);
                assert!(plan(&config, &envelope).unwrap().encrypted());
                let wire = prepare(&raw, &envelope, &config).unwrap();
                assert!(!String::from_utf8_lossy(&wire).contains("private test body"));
                fs::write(root.join("bob.eml"), wire).unwrap();
            }
            "alice-reply" => {
                let wire = fs::read(root.join("bob.eml")).unwrap();
                observe(ALICE, &wire).unwrap();
                let (inner, signature) = super::super::decrypt_observed(&wire, Some(ALICE))
                    .unwrap()
                    .unwrap();
                assert!(matches!(signature, super::super::Signature::Known(_)));
                assert!(String::from_utf8_lossy(&inner).contains("private test body"));
                let (_, envelope) = message(ALICE, BOB);
                assert!(plan(&config, &envelope).unwrap().encrypted());
            }
            "carol-first" => {
                let (raw, envelope) = message(CAROL, ALICE);
                let wire = prepare(&raw, &envelope, &config).unwrap();
                fs::write(root.join("carol.eml"), wire).unwrap();
            }
            "alice-group" => {
                observe(ALICE, &fs::read(root.join("carol.eml")).unwrap()).unwrap();
                let email = lettre::Message::builder()
                    .from(ALICE.parse().unwrap())
                    .to(BOB.parse().unwrap())
                    .cc(CAROL.parse().unwrap())
                    .subject("Group Gossip")
                    .singlepart(lettre::message::SinglePart::plain("group test".to_owned()))
                    .unwrap();
                let wire = prepare(&email.formatted(), email.envelope(), &config).unwrap();
                assert!(!String::from_utf8_lossy(&wire).contains("Autocrypt-Gossip:"));
                fs::write(root.join("group.eml"), wire).unwrap();
            }
            "bob-group" => {
                let wire = fs::read(root.join("group.eml")).unwrap();
                let (inner, _) = super::super::decrypt_observed(&wire, Some(BOB))
                    .unwrap()
                    .unwrap();
                assert!(String::from_utf8_lossy(&inner).contains("Autocrypt-Gossip:"));
                let peer = extensions::peer_view(BOB, CAROL).unwrap().unwrap();
                assert_eq!(peer.source, "Gossip");
                assert!(!peer.verified);
                let (_, envelope) = message(BOB, CAROL);
                let mut required = config.clone();
                required.require_encryption();
                assert!(plan(&required, &envelope).unwrap().encrypted());
                extensions::verify_peer(BOB, CAROL, &peer.fingerprint).unwrap();
                assert!(extensions::peer_view(BOB, CAROL).unwrap().unwrap().verified);
            }
            "alice-export" => {
                let (message, code) = setup::create(ALICE, &config).unwrap();
                let raw = crate::outgoing::build_outgoing(&message, ALICE)
                    .unwrap()
                    .formatted();
                fs::write(root.join("setup.eml"), raw).unwrap();
                fs::write(root.join("setup-code"), code).unwrap();
                fs::write(
                    root.join("alice-fingerprint"),
                    read_state(&state_path(ALICE).unwrap())
                        .unwrap()
                        .own
                        .unwrap(),
                )
                .unwrap();
            }
            "alice-import" => {
                let raw = fs::read(root.join("setup.eml")).unwrap();
                let code = fs::read_to_string(root.join("setup-code")).unwrap();
                assert!(
                    setup::import(
                        ALICE,
                        &config,
                        &raw,
                        "0000-0000-0000-0000-0000-0000-0000-0000-0000"
                    )
                    .is_err()
                );
                assert!(
                    read_state(&state_path(ALICE).unwrap())
                        .unwrap()
                        .own
                        .is_none()
                );
                assert!(setup::import(ALICE, &config, &raw, &code).unwrap());
                assert_eq!(
                    read_state(&state_path(ALICE).unwrap())
                        .unwrap()
                        .own
                        .unwrap(),
                    fs::read_to_string(root.join("alice-fingerprint")).unwrap()
                );
                let wire = fs::read(root.join("bob.eml")).unwrap();
                let (inner, _) = super::super::decrypt_observed(&wire, Some(ALICE))
                    .unwrap()
                    .unwrap();
                assert!(String::from_utf8_lossy(&inner).contains("private test body"));
            }
            _ => panic!("unknown test stage"),
        }
        return;
    }
    let root = tempfile::tempdir().unwrap();
    for name in ["alice", "bob", "carol", "new-device"] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root.path().join(name))
            .unwrap();
    }
    for (stage, who) in [
        ("alice-first", "alice"),
        ("alice-recover", "alice"),
        ("bob-reply", "bob"),
        ("alice-reply", "alice"),
        ("carol-first", "carol"),
        ("alice-group", "alice"),
        ("bob-group", "bob"),
        ("alice-export", "alice"),
        ("alice-import", "new-device"),
    ] {
        let home = root.path().join(who);
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "openpgp::autocrypt::tests::real_autocrypt_exchange",
                "--ignored",
                "--nocapture",
            ])
            .env("JERC_AUTOCRYPT_TEST_STAGE", stage)
            .env("JERC_AUTOCRYPT_TEST_ROOT", root.path())
            .env("GNUPGHOME", &home)
            .env("XDG_DATA_HOME", home.join("data"))
            .status()
            .unwrap();
        if !result.success() {
            for name in ["alice", "bob", "carol", "new-device"] {
                let _ = Command::new("gpgconf")
                    .args(["--kill", "all"])
                    .env("GNUPGHOME", root.path().join(name))
                    .status();
            }
            panic!("Autocrypt exchange stage failed: {stage}");
        }
    }
    for name in ["alice", "bob", "carol", "new-device"] {
        let _ = Command::new("gpgconf")
            .args(["--kill", "all"])
            .env("GNUPGHOME", root.path().join(name))
            .status();
    }
}
