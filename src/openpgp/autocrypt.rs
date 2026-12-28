//! Direct Autocrypt key exchange and a conservative, account-local TOFU policy.
//! Separate direct, Gossip, WKD and manually verified key identities.
//! Untrusted certificates are bounded and inspected before import.
use super::{OpenPgpConfig, canonical_address, fingerprint, gpg};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

pub mod extensions;
pub mod setup;

const KEY_LIMIT: usize = 10 * 1024;
const STATE_LIMIT: u64 = 8 * 1024 * 1024;
const FRESHNESS: i64 = 35 * 24 * 60 * 60;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    own: Option<String>,
    peers: BTreeMap<String, Peer>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Peer {
    fingerprint: String,
    last_seen: i64,
    header_date: i64,
    mutual: bool,
    #[serde(default)]
    key_digest: String,
    conflict: bool,
    protected: bool,
    #[serde(default)]
    verified: Option<String>,
    #[serde(default)]
    candidate: Option<extensions::Candidate>,
    #[serde(default)]
    gossip: Option<extensions::Candidate>,
    #[serde(default)]
    wkd: Option<extensions::Candidate>,
}

/// Exact recipient fingerprints (including Bcc) chosen before submission.
/// None means a deliberately unencrypted first-contact message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    keys: Option<BTreeMap<String, String>>,
    own: Option<String>,
}

impl Plan {
    pub(crate) fn encrypted(&self) -> bool {
        self.keys.is_some()
    }
}

fn address(value: &str) -> Result<String> {
    ensure!(
        value.is_ascii()
            && value.len() <= 254
            && !value
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b';'),
        "Autocrypt requires an ASCII mailbox address"
    );
    let parsed: lettre::address::Address = value.parse().context("invalid Autocrypt address")?;
    Ok(canonical_address(parsed.as_ref()))
}

fn state_path(identity: &str) -> Result<PathBuf> {
    let identity = address(identity)?;
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, identity.as_bytes());
    let name = digest
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("");
    Ok(crate::paths::data_dir()
        .context("Autocrypt local data directory unavailable")?
        .join("autocrypt")
        .join(format!("{name}.json")))
}

fn read_state(path: &Path) -> Result<State> {
    match crate::credentials::read_private(path, STATE_LIMIT)? {
        Some(raw) => serde_json::from_slice(&raw).context("invalid Autocrypt peer state"),
        None => Ok(State::default()),
    }
}

fn write_state(path: &Path, state: &State) -> Result<()> {
    let parent = path
        .parent()
        .context("Autocrypt state directory unavailable")?;
    let raw = serde_json::to_vec(state)?;
    ensure!(
        raw.len() as u64 <= STATE_LIMIT,
        "Autocrypt peer store is full"
    );
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&raw)?;
    file.as_file().sync_all()?;
    file.persist(path).context("saving Autocrypt peer state")?;
    Ok(())
}

// Lock mutations across the foreground, background and detached worker.
// UI planning only reads the atomic snapshots and never waits for GnuPG.
struct StateLock(fs::File);
impl Drop for StateLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn state_lock(path: &Path) -> Result<StateLock> {
    let parent = path
        .parent()
        .context("Autocrypt state directory unavailable")?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(parent)?;
    let meta = fs::symlink_metadata(parent)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "unsafe Autocrypt state directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.mode() & 0o077 == 0 && meta.uid() == rustix::process::geteuid().as_raw(),
            "Autocrypt state directory must be owner-only"
        );
    }
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let lock = options.open(path.with_extension("lock"))?;
    let meta = lock.metadata()?;
    ensure!(meta.is_file(), "Autocrypt lock must be a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.mode() & 0o077 == 0 && meta.uid() == rustix::process::geteuid().as_raw(),
            "Autocrypt lock must be owner-only"
        );
    }
    // Only workers take the lock. A bounded busy failure preserves the outbox.
    let start = std::time::Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(StateLock(lock)),
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => bail!("Autocrypt peer store is busy; retry"),
        }
    }
}

fn plan_for(
    config: &OpenPgpConfig,
    state: &State,
    sender: &str,
    recipients: &[String],
) -> Result<Plan> {
    let own = if config.self_key.is_empty() {
        state.own.as_deref().map(fingerprint).transpose()?
    } else {
        Some(fingerprint(&config.self_key)?)
    };
    let mut manual = BTreeMap::new();
    for (addr, key) in &config.recipients {
        ensure!(
            manual.insert(address(addr)?, fingerprint(key)?).is_none(),
            "duplicate Autocrypt recipient pin"
        );
    }
    let mut keys = BTreeMap::new();
    let mut missing = None;
    let mut mutual = true;
    let mut required = config.requires_encryption();
    ensure!(!recipients.is_empty(), "Autocrypt: missing recipients");
    for addr in recipients {
        if addr == sender {
            continue;
        }
        if let Some(key) = manual.get(addr) {
            required = true;
            keys.insert(addr.clone(), key.clone());
            continue;
        }
        if let Some(peer) = state.peers.get(addr) {
            ensure!(
                !peer.conflict,
                "Autocrypt key changed for {addr}; verify fingerprint and configure an explicit recipient pin"
            );
            required |= peer.protected;
            if let Some(key) = &peer.verified {
                required = true;
                keys.insert(addr.clone(), fingerprint(key)?);
                continue;
            }
            if !peer.fingerprint.is_empty() {
                keys.insert(addr.clone(), fingerprint(&peer.fingerprint)?);
                mutual &=
                    peer.mutual && peer.last_seen.saturating_sub(peer.header_date) <= FRESHNESS;
                continue;
            }
            if let Some(key) = &peer.wkd {
                // User explicitly requested domain discovery. No initial
                // plaintext downgrade after a successful lookup.
                required = true;
                keys.insert(addr.clone(), fingerprint(&key.fingerprint)?);
                continue;
            }
            if let Some(key) = &peer.gossip {
                keys.insert(addr.clone(), fingerprint(&key.fingerprint)?);
                // Gossip is a fallback for encrypted replies, not a mutual preference.
                mutual = false;
                continue;
            }
        }
        mutual = false;
        missing = Some(addr);
    }
    if required && let Some(addr) = missing {
        bail!("Autocrypt: no key for {addr}; encryption required, email not sent");
    }
    let encrypt = required || (missing.is_none() && config.prefer_encrypt && mutual);
    Ok(Plan {
        keys: encrypt.then_some(keys),
        own,
    })
}

fn envelope_addresses(envelope: &lettre::address::Envelope) -> Result<(String, Vec<String>)> {
    let sender = address(envelope.from().context("Autocrypt requires From")?.as_ref())?;
    let recipients = envelope
        .to()
        .iter()
        .map(|a| address(a.as_ref()))
        .collect::<Result<Vec<_>>>()?;
    Ok((sender, recipients))
}

pub(crate) fn plan(config: &OpenPgpConfig, envelope: &lettre::address::Envelope) -> Result<Plan> {
    let (sender, recipients) = envelope_addresses(envelope)?;
    let state = read_state(&state_path(&sender)?)?;
    plan_for(config, &state, &sender, &recipients)
}

pub(crate) fn checked_plan(config: &OpenPgpConfig, current: Plan) -> Result<Plan> {
    if let Some(previous) = &config.snapshot {
        ensure!(
            previous.keys == current.keys
                && (previous.own.is_none() || previous.own == current.own),
            "Autocrypt encryption decision changed; review the email again"
        );
    }
    Ok(current)
}

fn run_gpg(args: &[&str], input: Option<&[u8]>) -> Result<crate::process_safety::Output> {
    let mut cmd = gpg();
    cmd.args(args);
    crate::process_safety::run(
        &mut cmd,
        input,
        64 * 1024,
        64 * 1024,
        Duration::from_secs(60),
    )
    .context("Autocrypt requires GnuPG (gpg)")
}

// Autocrypt transferable public key profile: one public primary, UID,
// self-signature, public encryption subkey, subkey binding signature.
// Never pass unknown or private packets to GnuPG's import operation.
fn public_packets(mut data: &[u8]) -> bool {
    for expected in [6, 13, 2, 14, 2] {
        let Some((&header, rest)) = data.split_first() else {
            return false;
        };
        if header & 0x80 == 0 {
            return false;
        }
        data = rest;
        let (tag, length) = if header & 0x40 != 0 {
            let Some((&first, rest)) = data.split_first() else {
                return false;
            };
            data = rest;
            let length = match first {
                0..=191 => usize::from(first),
                192..=223 => {
                    let Some((&second, rest)) = data.split_first() else {
                        return false;
                    };
                    data = rest;
                    (usize::from(first) - 192) * 256 + usize::from(second) + 192
                }
                255 => {
                    let Some(bytes) = data.get(..4) else {
                        return false;
                    };
                    data = &data[4..];
                    u32::from_be_bytes(bytes.try_into().expect("four bytes")) as usize
                }
                _ => return false,
            };
            (header & 0x3f, length)
        } else {
            let count = match header & 3 {
                0 => 1,
                1 => 2,
                2 => 4,
                _ => return false,
            };
            let Some(bytes) = data.get(..count) else {
                return false;
            };
            let length = bytes.iter().fold(0usize, |n, b| n * 256 + usize::from(*b));
            data = &data[count..];
            ((header >> 2) & 15, length)
        };
        if tag != expected || length == 0 || length > data.len() {
            return false;
        }
        data = &data[length..];
    }
    data.is_empty()
}

fn inspect_key(data: &[u8]) -> Result<Option<String>> {
    if data.len() > KEY_LIMIT || !public_packets(data) {
        return Ok(None);
    }
    let output = run_gpg(
        &[
            "--with-colons",
            "--import-options",
            "show-only",
            "--dry-run",
            "--import",
        ],
        Some(data),
    )?;
    if !output.status.success() {
        return Ok(None);
    }
    let records = std::str::from_utf8(&output.stdout)?;
    let mut primary = false;
    let mut key = None;
    let mut encryption = false;
    for line in records.lines() {
        let fields: Vec<_> = line.split(':').collect();
        match fields.first().copied() {
            Some("pub") => {
                if primary
                    || fields
                        .get(1)
                        .is_some_and(|v| matches!(*v, "r" | "e" | "d" | "i"))
                {
                    return Ok(None);
                }
                primary = true;
            }
            Some("fpr") if primary && key.is_none() => {
                key = fields.get(9).and_then(|k| fingerprint(k).ok());
            }
            Some("sub") => {
                encryption |= fields.get(11).is_some_and(|v| v.contains('e'))
                    && !fields
                        .get(1)
                        .is_some_and(|v| matches!(*v, "r" | "e" | "d" | "i"));
            }
            _ => {}
        }
    }
    Ok(if encryption { key } else { None })
}

fn import_key(data: &[u8]) -> Result<()> {
    let output = run_gpg(
        &["--import-options", "import-minimal", "--import"],
        Some(data),
    )?;
    ensure!(
        output.status.success(),
        "Autocrypt public key import failed"
    );
    Ok(())
}

/// GnuPG's keyring survives deletion of Jerc's data directory. Recover only
/// an unambiguous matching secret primary, never silently rotate an existing
/// identity. The bracketed selector is GnuPG's exact mailbox match.
fn secret_primary_fingerprints(records: &str) -> Result<Vec<String>> {
    let mut primary = false;
    let mut keys = Vec::new();
    for line in records.lines() {
        let mut fields = line.split(':');
        match fields.next() {
            Some("sec") => primary = true,
            Some("ssb") | Some("pub") | Some("sub") => primary = false,
            Some("fpr") if primary => {
                let key = fields.nth(8).context("missing GnuPG primary fingerprint")?;
                keys.push(fingerprint(key)?);
                primary = false;
            }
            _ => {}
        }
    }
    keys.sort_unstable();
    keys.dedup();
    Ok(keys)
}

fn missing_secret_key(status: &str) -> bool {
    // The low 16 bits of a gpg-error status number hold the error code.
    status.lines().any(|line| line.strip_prefix("[GNUPG:] ERROR keylist.getkey ")
        .and_then(|value| value.parse::<u32>().ok())
        .is_some_and(|code| code & 0xffff == 17))
}

fn recover_own_key(sender: &str) -> Result<Option<String>> {
    let selector = format!("<{sender}>");
    let listing = run_gpg(&["--with-colons", "--list-secret-keys", &selector], None)?;
    if !listing.status.success() {
        ensure!(missing_secret_key(&String::from_utf8_lossy(&listing.stderr))
            && secret_primary_fingerprints(std::str::from_utf8(&listing.stdout)?)?.is_empty(),
            "Autocrypt: cannot inspect GnuPG secret keys; check gpg-agent and keyring permissions");
        // A public key without its private part is not permission to replace
        // an identity. In particular, another Jerc account may have learned it.
        let public = run_gpg(&["--with-colons", "--list-keys", &selector], None)?;
        ensure!(!public.status.success()
            && String::from_utf8_lossy(&public.stderr).lines().any(|line|
                line.strip_prefix("[GNUPG:] ERROR keylist.getkey ")
                    .and_then(|value| value.parse::<u32>().ok())
                    .is_some_and(|code| code & 0xffff == 9)),
            "Autocrypt: existing public key or unreadable keyring; restore your secret key before sending");
        return Ok(None);
    }
    let keys = secret_primary_fingerprints(std::str::from_utf8(&listing.stdout)?)?;
    ensure!(keys.len() == 1,
        "Autocrypt: multiple or ambiguous secret keys for this address; set self_key to the intended full fingerprint");
    let key = keys.into_iter().next().context("missing GnuPG secret key")?;
    let uid_matches = std::str::from_utf8(&listing.stdout)?.lines().any(|line| {
        line.starts_with("uid:") && line.split(':').nth(9) == Some(selector.as_str())
    });
    ensure!(uid_matches,
        "Autocrypt: existing key does not have Jerc's exact mailbox UID; set self_key explicitly");
    Ok(Some(key))
}

fn generate_key(sender: &str) -> Result<String> {
    let uid = format!("<{sender}>");
    let output = run_gpg(
        &[
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-generate-key",
            &uid,
            "ed25519",
            "cert,sign",
            "0",
        ],
        None,
    )?;
    ensure!(output.status.success(), "Autocrypt key generation failed; check gpg-agent, permissions and existing keys for this address");
    let key = String::from_utf8_lossy(&output.stderr)
        .lines()
        .find_map(|line| line.strip_prefix("[GNUPG:] KEY_CREATED P "))
        .map(fingerprint)
        .transpose()?
        .context("GnuPG did not report generated key")?;
    let sub = run_gpg(
        &[
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-add-key",
            &key,
            "cv25519",
            "encr",
            "0",
        ],
        None,
    )?;
    ensure!(
        sub.status.success(),
        "Autocrypt encryption subkey generation failed"
    );
    Ok(key)
}

fn export_key(key: &str) -> Result<Vec<u8>> {
    let output = run_gpg(
        &["--export-options", "export-minimal", "--export", key],
        None,
    )?;
    ensure!(
        output.status.success()
            && output.stdout.len() <= KEY_LIMIT
            && public_packets(&output.stdout),
        "Autocrypt requires a minimal public certificate with one UID and one encryption subkey"
    );
    ensure!(
        inspect_key(&output.stdout)?.as_deref() == Some(key),
        "Autocrypt key is unusable"
    );
    let secret = run_gpg(&["--with-colons", "--list-secret-keys", key], None)?;
    let secret_records = std::str::from_utf8(&secret.stdout)?;
    ensure!(
        secret.status.success()
            && secret_records.lines().any(|l| l.starts_with("sec:"))
            && secret_records.lines().any(|line| {
                let fields: Vec<_> = line.split(':').collect();
                fields.first() == Some(&"ssb")
                    && fields.get(11).is_some_and(|value| value.contains('e'))
                    && !fields.get(1).is_some_and(|value| matches!(*value, "r" | "e" | "d" | "i"))
                    && fields.get(14).is_some_and(|value| !value.is_empty() && *value != "#")
            }),
        "Autocrypt requires the sender's secret primary and encryption subkey"
    );
    Ok(output.stdout)
}

fn header(sender: &str, data: &[u8], mutual: bool) -> Vec<u8> {
    let preference = if mutual {
        "; prefer-encrypt=mutual"
    } else {
        ""
    };
    let mut output = format!("Autocrypt: addr={sender}{preference};\r\n keydata=").into_bytes();
    for (i, chunk) in STANDARD.encode(data).as_bytes().chunks(64).enumerate() {
        if i != 0 {
            output.extend_from_slice(b"\r\n ");
        }
        output.extend_from_slice(chunk);
    }
    output.extend_from_slice(b"\r\n");
    output
}

pub(crate) fn prepare(
    raw: &[u8],
    envelope: &lettre::address::Envelope,
    config: &OpenPgpConfig,
) -> Result<Vec<u8>> {
    let (sender, recipients) = envelope_addresses(envelope)?;
    let path = state_path(&sender)?;
    let _guard = state_lock(&path)?;
    let mut state = read_state(&path)?;
    let plan = checked_plan(config, plan_for(config, &state, &sender, &recipients)?)?;
    let own = match plan.own {
        Some(key) => key,
        None => {
            match recover_own_key(&sender)? {
                Some(key) => key,
                None => generate_key(&sender)?,
            }
        }
    };
    let keydata = export_key(&own)
        .context("Autocrypt: sender key unusable; restore its secret encryption subkey or configure a compatible self_key")?;
    if state.own.as_ref() != Some(&own) {
        state.own = Some(own.clone());
        write_state(&path, &state)?;
    }
    let wire = if let Some(keys) = plan.keys {
        let mut resolved = config.clone();
        resolved.self_key = own;
        resolved.recipients = keys;
        resolved.sign = true;
        let enriched = extensions::inject_gossip(raw, &resolved.recipients)?;
        let encrypted = super::encrypt(&enriched, envelope, &resolved)?;
        // Record the privacy expectation before the transport can submit.
        for addr in recipients {
            if addr != sender {
                state.peers.entry(addr).or_default().protected = true;
            }
        }
        write_state(&path, &state)?;
        encrypted
    } else {
        raw.to_vec()
    };
    let mut output = header(&sender, &keydata, config.prefer_encrypt);
    output.extend_from_slice(&wire);
    Ok(output)
}

struct Advertisement {
    data: Vec<u8>,
    mutual: bool,
}

fn parse_header(value: &str, sender: &str) -> Option<Advertisement> {
    let (mut addr, mut key, mut preference) = (None, None, None);
    for attr in value.split(';') {
        let (name, value) = attr.trim().split_once('=')?;
        let value = value.trim();
        match name.trim() {
            "addr" if addr.is_none() => addr = Some(address(value).ok()?),
            "keydata" if key.is_none() => key = Some(value),
            "prefer-encrypt"
                if preference.is_none() && matches!(value, "mutual" | "nopreference") =>
            {
                preference = Some(value)
            }
            name if name.starts_with('_') => {}
            _ => return None,
        }
    }
    if addr.as_deref() != Some(sender) {
        return None;
    }
    let encoded: String = key?.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if encoded.len() > KEY_LIMIT.div_ceil(3) * 4 {
        return None;
    }
    let data = STANDARD.decode(encoded).ok()?;
    if !public_packets(&data) {
        return None;
    }
    Some(Advertisement {
        data,
        mutual: preference == Some("mutual"),
    })
}

// Limit header processing independently of attachments; count actual From
// fields, and never interpret an attached or quoted Autocrypt header.
fn headers(raw: &[u8]) -> Option<Vec<(String, String)>> {
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut consumed = 0;
    for line in raw.split(|b| *b == b'\n') {
        consumed += line.len() + 1;
        if consumed > 256 * 1024 {
            return None;
        }
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            return Some(fields);
        }
        if line.starts_with(b" ") || line.starts_with(b"\t") {
            let (_, value) = fields.last_mut()?;
            value.push(' ');
            value.push_str(String::from_utf8_lossy(line).trim());
        } else {
            let line = String::from_utf8_lossy(line);
            let (name, value) = line.split_once(':')?;
            fields.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    None
}

/// Keep only the bounded headers needed for discovery, never the body.
pub(crate) fn header_observation(raw: &[u8]) -> Option<String> {
    let fields = headers(raw)?;
    if !fields.iter().any(|(name, _)| name == "autocrypt") {
        return None;
    }
    let mut result = String::new();
    for (name, value) in fields {
        if matches!(
            name.as_str(),
            "from" | "date" | "content-type" | "autocrypt"
        ) {
            if value.contains(['\r', '\n', '\0']) {
                return None;
            }
            result.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    result.push_str("\r\n");
    (result.len() <= 32 * 1024).then_some(result)
}

pub(crate) fn observe(identity: &str, raw: &[u8]) -> Result<()> {
    let Some(fields) = headers(raw) else {
        return Ok(());
    };
    if fields.iter().filter(|(name, _)| name == "from").count() != 1 {
        return Ok(());
    }
    let Some(message) = mail_parser::MessageParser::new().parse(raw) else {
        return Ok(());
    };
    if message.root_part().is_content_type("multipart", "report") {
        return Ok(());
    }
    let Some(from) = message.from() else {
        return Ok(());
    };
    let mut mailboxes = from.mailboxes();
    let Some(sender) = mailboxes
        .next()
        .and_then(|m| m.address().and_then(|a| address(a).ok()))
    else {
        return Ok(());
    };
    if mailboxes.next().is_some() || sender == address(identity)? {
        return Ok(());
    }
    let Some(date) = message.date() else {
        return Ok(());
    };
    let date = date.to_timestamp().min(chrono::Utc::now().timestamp());
    let mut ads = fields
        .iter()
        .filter(|(name, _)| name == "autocrypt")
        .filter_map(|(_, value)| parse_header(value, &sender));
    let ad = ads.next().filter(|_| ads.next().is_none());
    let path = state_path(identity)?;
    if ad.is_none() && !read_state(&path)?.peers.contains_key(&sender) {
        return Ok(());
    }
    let _guard = state_lock(&path)?;
    let mut state = read_state(&path)?;
    let old = state.peers.get(&sender).cloned();
    let peer = state.peers.entry(sender).or_default();
    peer.last_seen = peer.last_seen.max(date);
    if let Some(ad) = ad
        && date >= peer.header_date
        && peer.candidate.as_ref().is_none_or(|c| date >= c.date)
    {
        let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &ad.data);
        let digest = digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join("");
        if !peer.fingerprint.is_empty() && peer.key_digest == digest {
            // Exact previously inspected certificate; no subprocess needed.
            peer.header_date = date;
            peer.mutual = ad.mutual;
        } else if let Some(key) = inspect_key(&ad.data)? {
            let pinned = peer
                .verified
                .as_deref()
                .or_else(|| (!peer.fingerprint.is_empty()).then_some(peer.fingerprint.as_str()))
                .or_else(|| peer.wkd.as_ref().map(|k| k.fingerprint.as_str()))
                .or_else(|| {
                    peer.gossip
                        .as_ref()
                        .filter(|_| peer.protected)
                        .map(|k| k.fingerprint.as_str())
                });
            if pinned.is_some_and(|pin| pin != key) {
                peer.conflict = true;
                peer.candidate = Some(extensions::Candidate::new(key, date, &ad.data));
            } else {
                // Import only the same or first pin; a changed key never replaces it.
                import_key(&ad.data)?;
                peer.fingerprint = key;
                peer.key_digest = digest;
                peer.header_date = date;
                peer.mutual = ad.mutual;
            }
        }
    }
    if old.as_ref() != Some(&*peer) {
        write_state(&path, &state)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
