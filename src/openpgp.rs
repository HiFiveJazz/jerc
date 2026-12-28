//! Opt-in, fail-closed OpenPGP/MIME. GnuPG owns the private keys and crypto;
//! Jerc preserves the SMTP envelope and pins fingerprints, including
//! opt-in Autocrypt peer keys learned from incoming mail.
use anyhow::{Context, Result, anyhow, ensure};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
    time::Duration,
};

pub mod autocrypt;

const MAX_MESSAGE: usize = crate::mail::MAX_RAW_MESSAGE_BYTES;
const MAX_ARMOR: usize = 48 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncryptionMode {
    #[default]
    Manual,
    Automatic,
    Required,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenPgpConfig {
    #[serde(default)]
    pub self_key: String,
    #[serde(default)]
    pub mode: EncryptionMode,
    #[serde(default)]
    pub prefer_encrypt: bool,
    // Stored with a durable send, never populated by discovery alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<autocrypt::Plan>,
    #[serde(default)]
    pub recipients: BTreeMap<String, String>,
    #[serde(default = "default_sign")]
    pub sign: bool,
    /// Hide recipient key IDs (some OpenKeychain clients cannot decrypt these).
    #[serde(default = "default_sign")]
    pub hide_recipient_ids: bool,
}

fn default_sign() -> bool {
    true
}

fn fingerprint(value: &str) -> Result<String> {
    ensure!(
        matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "OpenPGP requires a complete hexadecimal key fingerprint"
    );
    Ok(value.to_ascii_uppercase())
}

fn canonical_address(value: &str) -> String {
    // Domain case is insignificant; preserve the potentially case-sensitive
    // local part, aliases and plus tags rather than guessing key ownership.
    value.rsplit_once('@').map_or_else(
        || value.to_owned(),
        |(local, domain)| format!("{local}@{}", domain.to_ascii_lowercase()),
    )
}

impl OpenPgpConfig {
    pub(crate) fn autocrypt_enabled(&self) -> bool {
        self.mode != EncryptionMode::Manual
    }

    pub(crate) fn requires_encryption(&self) -> bool {
        self.mode != EncryptionMode::Automatic
    }

    pub(crate) fn require_encryption(&mut self) {
        if self.autocrypt_enabled() {
            self.mode = EncryptionMode::Required;
        }
    }

    pub(crate) fn recipient_keys(
        &self,
        envelope: &lettre::address::Envelope,
    ) -> Result<BTreeSet<String>> {
        let own = fingerprint(&self.self_key)?;
        let mut pins = BTreeMap::new();
        for (address, key) in &self.recipients {
            let parsed: lettre::address::Address = address
                .parse()
                .context("invalid OpenPGP recipient address")?;
            let address = canonical_address(parsed.as_ref());
            ensure!(
                pins.insert(address, fingerprint(key)?).is_none(),
                "duplicate OpenPGP recipient address"
            );
        }
        let from = envelope
            .from()
            .map(|address| canonical_address(address.as_ref()));
        let mut keys = BTreeSet::from([own.clone()]);
        for address in envelope.to() {
            let address = canonical_address(address.as_ref());
            let key = if from.as_ref() == Some(&address) {
                &own
            } else {
                pins.get(&address).ok_or_else(|| {
                    anyhow!("OpenPGP: no pinned key for {address}; email was not sent")
                })?
            };
            keys.insert(key.clone());
        }
        ensure!(!envelope.to().is_empty(), "OpenPGP: missing recipients");
        Ok(keys)
    }
}

fn gpg() -> Command {
    let mut cmd = Command::new("gpg");
    cmd.args([
        "--no-options",
        "--batch",
        "--no-tty",
        "--no-auto-key-retrieve",
        "--no-auto-key-import",
        "--auto-key-locate",
        "local",
        "--status-fd",
        "2",
    ]);
    cmd
}

/// Separate the MIME entity from routing headers, preserving folded lines.
/// The outer Bcc header is never serialized even if a caller supplies one.
fn split_entity(raw: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let split = raw
        .windows(4)
        .position(|p| p == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("OpenPGP: missing MIME header boundary"))?;
    let headers = std::str::from_utf8(&raw[..split]).context("invalid outgoing MIME headers")?;
    let mut outer = Vec::new();
    let mut inner = Vec::new();
    let mut destination = 0;
    for line in headers.split("\r\n") {
        if !line.starts_with([' ', '\t']) {
            let name = line
                .split_once(':')
                .ok_or_else(|| anyhow!("invalid outgoing MIME header"))?
                .0
                .to_ascii_lowercase();
            destination = if name == "bcc" || name == "mime-version" {
                0
            } else if name.starts_with("content-") || name == "autocrypt-gossip" {
                2
            } else {
                1
            };
        }
        let buffer = match destination {
            1 => &mut outer,
            2 => &mut inner,
            _ => continue,
        };
        buffer.extend_from_slice(line.as_bytes());
        buffer.extend_from_slice(b"\r\n");
    }
    inner.extend_from_slice(b"\r\n");
    inner.extend_from_slice(&raw[split + 4..]);
    ensure!(
        inner.len() <= MAX_MESSAGE,
        "OpenPGP: MIME entity exceeds size limit"
    );
    Ok((outer, inner))
}

fn wrap_armor(mut outer: Vec<u8>, armor: &[u8]) -> Result<Vec<u8>> {
    let armor = std::str::from_utf8(armor).context("invalid OpenPGP armor")?;
    ensure!(
        armor.starts_with("-----BEGIN PGP MESSAGE-----")
            && armor.trim_end().ends_with("-----END PGP MESSAGE-----"),
        "invalid OpenPGP armor"
    );
    let mut random = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| anyhow!("secure randomness unavailable"))?;
    let boundary = format!("jerc-pgp-{:032x}", u128::from_be_bytes(random));
    outer.extend_from_slice(format!(
        "MIME-Version: 1.0\r\nContent-Type: multipart/encrypted;\r\n protocol=\"application/pgp-encrypted\"; boundary=\"{boundary}\"\r\n\r\n\
         --{boundary}\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
         --{boundary}\r\nContent-Type: application/octet-stream\r\nContent-Transfer-Encoding: 7bit\r\n\r\n"
    ).as_bytes());
    for line in armor.lines() {
        outer.extend_from_slice(line.as_bytes());
        outer.extend_from_slice(b"\r\n");
    }
    outer.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(outer)
}

pub(crate) fn encrypt(
    raw: &[u8],
    envelope: &lettre::address::Envelope,
    config: &OpenPgpConfig,
) -> Result<Vec<u8>> {
    encrypt_with(raw, envelope, config, &mut gpg())
}

fn encrypt_with(
    raw: &[u8],
    envelope: &lettre::address::Envelope,
    config: &OpenPgpConfig,
    command: &mut Command,
) -> Result<Vec<u8>> {
    let keys = config.recipient_keys(envelope)?;
    let (outer, inner) = split_entity(raw)?;
    // Trust the explicit, externally verified fingerprint mapping only.
    // Default to hiding recipient key IDs; explicit compatibility mode
    // is allowed only when the wire builder has ruled out Bcc.
    command.args([
        "--trust-model",
        "always",
        if config.hide_recipient_ids { "--throw-keyids" } else { "--no-throw-keyids" },
        "--armor",
        "--encrypt",
    ]);
    if config.sign {
        command.args(["--sign", "--local-user", &fingerprint(&config.self_key)?]);
    }
    for key in keys {
        command.arg("--recipient").arg(key);
    }
    let output = crate::process_safety::run(
        command,
        Some(&inner),
        MAX_ARMOR,
        128 * 1024,
        Duration::from_secs(120),
    )
    .context("OpenPGP encryption failed; check GnuPG and unlock your key")?;
    ensure!(
        output.status.success(),
        "OpenPGP encryption failed; check pinned keys and unlock your key"
    );
    wrap_armor(outer, &output.stdout)
}

pub(crate) fn is_encrypted(message: &mail_parser::Message<'_>) -> bool {
    message
        .root_part()
        .is_content_type("multipart", "encrypted")
        && message
            .root_part()
            .content_type()
            .and_then(|ct| ct.attribute("protocol"))
            .is_some_and(|p| p.eq_ignore_ascii_case("application/pgp-encrypted"))
}

/// Only accept the two direct children of an RFC 3156 encrypted entity.
/// Never attempt to decrypt an arbitrary attachment or nested MIME entity.
fn encrypted_payload(message: &mail_parser::Message<'_>) -> Result<Vec<u8>> {
    ensure!(is_encrypted(message), "not an OpenPGP/MIME message");
    let root = message.root_part();
    let mut parts = root.children();
    ensure!(parts.len() == 2, "invalid OpenPGP/MIME structure");
    let control = parts.next().expect("two parts");
    let cipher = parts.next().expect("two parts");
    ensure!(
        control.is_content_type("application", "pgp-encrypted")
            && cipher.is_content_type("application", "octet-stream"),
        "invalid OpenPGP/MIME parts"
    );
    let (version, problems) = control.decoded_checked();
    ensure!(
        problems.is_empty()
            && std::str::from_utf8(&version).is_ok_and(|v| v.trim() == "Version: 1"),
        "unsupported OpenPGP/MIME version"
    );
    let (bytes, problems) = cipher.decoded_checked();
    ensure!(
        problems.is_empty() && !bytes.is_empty() && bytes.len() <= MAX_ARMOR,
        "invalid OpenPGP ciphertext"
    );
    Ok(bytes.into_owned())
}

/// Return plaintext only after GnuPG finishes and confirms successful,
/// integrity-protected decryption. This does not authenticate the mail's From.
pub(crate) fn decrypt(raw: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(decrypt_detailed(raw, &mut gpg())?.map(|(inner, _)| inner))
}

#[cfg(test)]
fn decrypt_with(raw: &[u8], command: &mut Command) -> Result<Option<Vec<u8>>> {
    Ok(decrypt_detailed(raw, command)?.map(|(inner, _)| inner))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Signature {
    #[default]
    Unavailable,
    Unsigned,
    Pending,
    UnknownKey,
    Invalid,
    Valid(String),
    Known(String),
    Verified(String),
    Conflict(String),
}

fn signature_from_status(status: &str) -> Signature {
    let mut signatures = status
        .lines()
        .filter_map(|line| line.strip_prefix("[GNUPG:] VALIDSIG "))
        .filter_map(|line| {
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            // VALIDSIG's final optional field is the primary-key fingerprint.
            fingerprint(fields.get(9).or_else(|| fields.first())?).ok()
        });
    match (signatures.next(), signatures.next()) {
        (Some(key), None) => Signature::Valid(key),
        (None, None) => Signature::Unsigned,
        _ => Signature::Unavailable,
    }
}

fn decrypt_detailed(raw: &[u8], command: &mut Command) -> Result<Option<(Vec<u8>, Signature)>> {
    ensure!(raw.len() <= MAX_ARMOR, "OpenPGP message exceeds size limit");
    let parsed = mail_parser::MessageParser::new()
        .parse(raw)
        .context("invalid MIME message")?;
    if !is_encrypted(&parsed) {
        return Ok(None);
    }
    let cipher = encrypted_payload(&parsed)?;
    command.arg("--decrypt");
    let output = crate::process_safety::run(
        command,
        Some(&cipher),
        MAX_MESSAGE,
        128 * 1024,
        Duration::from_secs(120),
    )
    .context("OpenPGP decryption failed; check GnuPG and unlock your key")?;
    let status = std::str::from_utf8(&output.stderr).unwrap_or("");
    ensure!(
        decryption_status_ok(output.status.success(), output.status.code(), status),
        "OpenPGP decryption or integrity check failed; no plaintext was displayed"
    );
    Ok(Some((output.stdout, signature_from_status(status))))
}

/// Collect Gossip only after the authenticated-integrity check succeeds.
pub(crate) fn decrypt_observed(
    raw: &[u8],
    identity: Option<&str>,
) -> Result<Option<(Vec<u8>, Signature)>> {
    decrypt_observed_inner(raw, identity, false)
}

/// Reply/forward must not silently proceed after failing to learn an advertised
/// key. Reading ordinary messages remains independent of learning.
pub(crate) fn decrypt_observed_for_reply(
    raw: &[u8],
    identity: Option<&str>,
) -> Result<Option<(Vec<u8>, Signature)>> {
    decrypt_observed_inner(raw, identity, true)
}

fn decrypt_observed_inner(
    raw: &[u8],
    identity: Option<&str>,
    strict_observation: bool,
) -> Result<Option<(Vec<u8>, Signature)>> {
    if let Some(identity) = identity {
        let observed = autocrypt::observe(identity, raw);
        if strict_observation {
            observed.context("Autocrypt could not learn the sender's key; check GnuPG and the peer store before replying")?;
        }
    }
    let mut result = decrypt_detailed(raw, &mut gpg())?;
    if let (Some(identity), Some((inner, signature))) = (identity, &mut result) {
        let _ = autocrypt::extensions::observe_gossip(identity, raw, inner);
        classify_signature(signature, identity, raw);
    }
    Ok(result)
}

fn classify_signature(signature: &mut Signature, identity: &str, raw: &[u8]) {
    if let Signature::Valid(key) = signature
        && let Some(peer) = autocrypt::extensions::sender_peer(identity, raw)
    {
        *signature = if peer.conflict || peer.fingerprint != *key {
            Signature::Conflict(key.clone())
        } else if peer.verified {
            Signature::Verified(key.clone())
        } else {
            Signature::Known(key.clone())
        };
    }
}

pub(crate) fn is_signed(message: &mail_parser::Message<'_>) -> bool {
    message.root_part().is_content_type("multipart", "signed")
        && message
            .root_part()
            .content_type()
            .and_then(|ct| ct.attribute("protocol"))
            .is_some_and(|p| p.eq_ignore_ascii_case("application/pgp-signature"))
}

/// Verify the exact first MIME child (RFC 3156). Render only that same
/// entity, not the unsigned outer routing fields or added MIME parts.
pub(crate) fn verify_signed(
    raw: &[u8],
    identity: Option<&str>,
) -> Result<Option<(Vec<u8>, Signature)>> {
    let parsed = mail_parser::MessageParser::new()
        .parse(raw)
        .context("invalid MIME message")?;
    if !is_signed(&parsed) {
        return Ok(None);
    }
    let root = parsed.root_part();
    let mut children = root.children();
    ensure!(children.len() == 2, "invalid OpenPGP signed message");
    let content = children.next().context("missing signed entity")?;
    let detached = children.next().context("missing signature")?;
    ensure!(
        detached.is_content_type("application", "pgp-signature"),
        "unexpected signature type"
    );
    let (sig, problems) = detached.decoded_checked();
    ensure!(
        problems.is_empty() && !sig.is_empty() && sig.len() <= 64 * 1024,
        "invalid signature encoding"
    );
    let bytes = content.raw();
    ensure!(
        bytes.len() <= MAX_MESSAGE,
        "signed message exceeds size limit"
    );
    // RFC 3156 signatures cover the MIME entity in canonical CRLF form.
    let mut canonical = Vec::with_capacity(bytes.len());
    for (i, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' && (i == 0 || bytes[i - 1] != b'\r') {
            canonical.push(b'\r');
        }
        canonical.push(byte);
    }
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(&sig)?;
    file.flush()?;
    let mut cmd = gpg();
    cmd.arg("--verify").arg(file.path()).arg("-");
    let mut status = match crate::process_safety::run(
        &mut cmd,
        Some(&canonical),
        4096,
        128 * 1024,
        Duration::from_secs(30),
    ) {
        Ok(output) => {
            let status = std::str::from_utf8(&output.stderr).unwrap_or("");
            if output.status.success() {
                match signature_from_status(status) {
                    Signature::Valid(key) => Signature::Valid(key),
                    _ => Signature::Invalid,
                }
            } else if status.lines().any(|s| s.starts_with("[GNUPG:] NO_PUBKEY ")) {
                Signature::UnknownKey
            } else {
                Signature::Invalid
            }
        }
        Err(_) => Signature::UnknownKey,
    };
    if let Some(identity) = identity {
        classify_signature(&mut status, identity, raw);
    }
    Ok(Some((bytes.to_vec(), status)))
}

// GnuPG can return 2 after successful decryption when other anonymous
// recipient packets have no matching secret key. Keep this exception narrow.
fn decryption_status_ok(success: bool, exit_code: Option<i32>, status: &str) -> bool {
    let records: Vec<_> = status
        .lines()
        .filter_map(|line| line.strip_prefix("[GNUPG:] "))
        .map(|line| line.split_once(' ').unwrap_or((line, "")))
        .collect();
    let has = |name| records.iter().any(|(code, _)| *code == name);
    if !has("DECRYPTION_OKAY")
        || !has("GOODMDC")
        || !has("END_DECRYPTION")
        || records.iter().any(|(code, _)| {
            matches!(
                *code,
                "BADMDC"
                    | "ERRMDC"
                    | "DECRYPTION_FAILED"
                    | "BADSIG"
                    | "ERRSIG"
                    | "NODATA"
                    | "ERROR"
                    | "BADARMOR"
                    | "UNEXPECTED"
                    | "NO_PUBKEY"
                    | "EXPSIG"
                    | "EXPKEYSIG"
                    | "REVKEYSIG"
            )
        })
    {
        return false;
    }
    if success {
        return !has("FAILURE");
    }
    exit_code == Some(2)
        && has("DECRYPTION_KEY")
        && has("NO_SECKEY")
        && records
            .iter()
            .any(|&(code, args)| code == "ENC_TO" && args.starts_with("0000000000000000 "))
        && records.iter().all(|&(code, args)| match code {
            "NO_SECKEY" => args == "0000000000000000",
            "FAILURE" => args == "gpg-exit 33554433",
            _ => true,
        })
        && records
            .iter()
            .filter(|(code, _)| *code == "FAILURE")
            .count()
            == 1
}

#[cfg(test)]
mod tests;
