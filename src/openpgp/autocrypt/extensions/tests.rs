use super::*;

const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";
const CAROL: &str = "carol@example.org";
const HIDDEN: &str = "hidden@example.org";

fn dummy_public() -> Vec<u8> {
    [6, 13, 2, 14, 2]
        .into_iter()
        .flat_map(|tag| [0xc0 | tag, 1, 42])
        .collect()
}

#[test]
fn gossip_only_from_decrypted_headers_for_visible_recipients() {
    let outer = b"From: alice@example.org\r\nTo: bob@example.org\r\nCc: carol@example.org\r\nBcc: hidden@example.org\r\n\r\nHello";
    let message = mail_parser::MessageParser::new().parse(outer).unwrap();
    let visible = visible_addresses(&message);
    assert!(visible.contains(BOB) && visible.contains(CAROL));
    assert!(!visible.contains(HIDDEN));
    let mut inner = gossip_header(BOB, &dummy_public());
    inner.extend(gossip_header(CAROL, &dummy_public()));
    inner.extend(gossip_header(HIDDEN, &dummy_public()));
    inner.extend_from_slice(b"Content-Type: text/plain\r\n\r\n");
    inner.extend(gossip_header(ALICE, &dummy_public()));
    let ads = unique_gossip(&inner, &visible);
    assert_eq!(
        ads.iter()
            .map(|(addr, _)| addr.as_str())
            .collect::<Vec<_>>(),
        [BOB, CAROL]
    );
    let mut duplicate = gossip_header(BOB, &dummy_public());
    duplicate.extend(inner);
    assert_eq!(
        unique_gossip(&duplicate, &visible)
            .iter()
            .map(|(addr, _)| addr.as_str())
            .collect::<Vec<_>>(),
        [CAROL]
    );
}

#[test]
fn gossip_required_reply_and_verified_key_precedence() {
    let config = OpenPgpConfig {
        mode: crate::openpgp::EncryptionMode::Automatic,
        self_key: String::new(),
        prefer_encrypt: true,
        recipients: BTreeMap::new(),
        sign: true,
        hide_recipient_ids: true,
        snapshot: None,
    };
    let mut state = State::default();
    let mut peer = Peer {
        gossip: Some(Candidate::new("A".repeat(40), 1, &dummy_public())),
        ..Peer::default()
    };
    state.peers.insert(BOB.into(), peer.clone());
    assert!(
        !plan_for(&config, &state, ALICE, &[BOB.into()])
            .unwrap()
            .encrypted()
    );
    let mut required = config.clone();
    required.require_encryption();
    assert_eq!(
        plan_for(&required, &state, ALICE, &[BOB.into()])
            .unwrap()
            .keys
            .unwrap()[BOB],
        "A".repeat(40)
    );
    peer.verified = Some("B".repeat(40));
    state.peers.insert(BOB.into(), peer.clone());
    assert_eq!(
        plan_for(&config, &state, ALICE, &[BOB.into()])
            .unwrap()
            .keys
            .unwrap()[BOB],
        "B".repeat(40)
    );
    peer.conflict = true;
    state.peers.insert(BOB.into(), peer);
    assert!(plan_for(&config, &state, ALICE, &[BOB.into()]).is_err());
}

#[test]
fn wkd_lookup_requires_encryption_and_never_downgrades_for_bcc() {
    let config = OpenPgpConfig {
        mode: crate::openpgp::EncryptionMode::Automatic,
        self_key: String::new(),
        prefer_encrypt: false,
        recipients: BTreeMap::new(),
        sign: true,
        hide_recipient_ids: true,
        snapshot: None,
    };
    let mut state = State::default();
    state.peers.insert(
        BOB.into(),
        Peer {
            wkd: Some(Candidate::new("B".repeat(40), 1, &dummy_public())),
            ..Peer::default()
        },
    );
    assert!(
        plan_for(&config, &state, ALICE, &[BOB.into()])
            .unwrap()
            .encrypted()
    );
    assert!(plan_for(&config, &state, ALICE, &[BOB.into(), HIDDEN.into()]).is_err());
}

#[test]
fn discovery_keeps_only_bounded_relevant_headers() {
    let mut raw = header(BOB, &dummy_public(), true);
    raw.extend_from_slice(b"From: bob@example.org\r\nDate: Mon, 1 Jan 2024 10:00:00 +0000\r\nSubject: secret\r\nTo: alice@example.org\r\n\r\nBody secret");
    let observation = header_observation(&raw).unwrap();
    assert!(observation.contains("autocrypt:"));
    assert!(observation.contains("from: bob@example.org"));
    assert!(!observation.contains("secret") && !observation.contains("To:"));
    assert!(header_observation(b"From: bob@example.org\r\n\r\nAutocrypt: fake").is_none());
}
