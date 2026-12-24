//! Offline regression checks for the cryptography provider used by Jerc.

use rustls::NamedGroup;

#[test]
fn aws_lc_prefers_hybrid_post_quantum_key_exchange_with_classical_fallback() {
    let provider = rustls::crypto::aws_lc_rs::default_provider();

    assert_eq!(
        provider.kx_groups.first().map(|group| group.name()),
        Some(NamedGroup::X25519MLKEM768),
        "the preferred TLS key exchange must remain hybrid post-quantum"
    );
    let groups: Vec<_> = provider
        .kx_groups
        .iter()
        .map(|group| group.name())
        .collect();
    assert!(
        groups.contains(&NamedGroup::X25519) || groups.contains(&NamedGroup::secp384r1),
        "classical fallback is required for mail servers without hybrid TLS"
    );
}
