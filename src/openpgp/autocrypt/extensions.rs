//! Level 1 Gossip, explicit domain key discovery, and fingerprint verification.
use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Candidate {
    pub(super) fingerprint: String,
    pub(super) date: i64,
    data: String,
}

impl Candidate {
    pub(super) fn new(fingerprint: String, date: i64, data: &[u8]) -> Self {
        Self {
            fingerprint,
            date,
            data: STANDARD.encode(data),
        }
    }

    fn bytes(&self) -> Result<Vec<u8>> {
        ensure!(
            self.data.len() <= KEY_LIMIT.div_ceil(3) * 4,
            "key advertisement too large"
        );
        Ok(STANDARD.decode(&self.data)?)
    }
}

/// Only publicly addressed recipients. Never use the SMTP envelope for
/// Gossip: it deliberately contains Bcc as well.
fn visible_addresses(message: &mail_parser::Message<'_>) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    for list in [message.to(), message.cc(), message.reply_to()]
        .into_iter()
        .flatten()
    {
        for mailbox in list.mailboxes() {
            if let Some(addr) = mailbox.address().and_then(|a| address(a).ok()) {
                result.insert(addr);
            }
        }
    }
    result
}

fn gossip_header(addr: &str, key: &[u8]) -> Vec<u8> {
    let direct = header(addr, key, false);
    let mut output = b"Autocrypt-Gossip:".to_vec();
    output.extend_from_slice(&direct[b"Autocrypt:".len()..]);
    output
}

pub(super) fn inject_gossip(raw: &[u8], keys: &BTreeMap<String, String>) -> Result<Vec<u8>> {
    let message = mail_parser::MessageParser::new()
        .parse(raw)
        .context("invalid outgoing MIME")?;
    let visible = visible_addresses(&message);
    let mut output = Vec::new();
    for (addr, key) in keys {
        if !visible.contains(addr) {
            continue;
        }
        let key = fingerprint(key)?;
        let exported = run_gpg(
            &["--export-options", "export-minimal", "--export", &key],
            None,
        )?;
        // The direct encryption path still supports explicitly configured
        // certificates that do not fit the minimal Autocrypt profile.
        if exported.status.success()
            && exported.stdout.len() <= KEY_LIMIT
            && public_packets(&exported.stdout)
        {
            output.extend_from_slice(&gossip_header(addr, &exported.stdout));
        }
        if output.len() > 128 * 1024 {
            break;
        }
    }
    output.extend_from_slice(raw);
    Ok(output)
}

fn unique_gossip(inner: &[u8], visible: &BTreeSet<String>) -> Vec<(String, Advertisement)> {
    let Some(fields) = headers(inner) else {
        return Vec::new();
    };
    let mut candidates = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    for (_, value) in fields.iter().filter(|(name, _)| name == "autocrypt-gossip") {
        let addr = value.split(';').find_map(|attr| {
            let (k, v) = attr.trim().split_once('=')?;
            (k.trim() == "addr")
                .then(|| address(v.trim()).ok())
                .flatten()
        });
        let Some(addr) = addr.filter(|a| visible.contains(a)) else {
            continue;
        };
        if let Some(ad) = parse_header(value, &addr)
            && candidates.insert(addr.clone(), ad).is_some()
        {
            duplicates.insert(addr);
        }
    }
    candidates
        .into_iter()
        .filter(|(a, _)| !duplicates.contains(a))
        .take(32)
        .collect()
}

pub(crate) fn observe_gossip(identity: &str, outer: &[u8], inner: &[u8]) -> Result<()> {
    let Some(message) = mail_parser::MessageParser::new().parse(outer) else {
        return Ok(());
    };
    let Some(date) = message.date() else {
        return Ok(());
    };
    let date = date.to_timestamp().min(chrono::Utc::now().timestamp());
    let visible = visible_addresses(&message);
    let candidates = unique_gossip(inner, &visible);
    if candidates.is_empty() {
        return Ok(());
    }
    let identity = address(identity)?;
    let path = state_path(&identity)?;
    let _guard = state_lock(&path)?;
    let mut state = read_state(&path)?;
    let mut changed = false;
    for (addr, ad) in candidates {
        if addr == identity {
            continue;
        }
        let peer = state.peers.entry(addr).or_default();
        if peer.verified.is_some()
            || !peer.fingerprint.is_empty()
            || peer.wkd.is_some()
            || peer.conflict
            || peer.gossip.as_ref().is_some_and(|c| c.date >= date)
        {
            continue;
        }
        let Some(key) = inspect_key(&ad.data)? else {
            continue;
        };
        // Do not let later third-party Gossip silently change a key already used.
        if let Some(old) = &peer.gossip
            && old.fingerprint != key
            && peer.protected
        {
            peer.conflict = true;
            peer.candidate = Some(Candidate::new(key, date, &ad.data));
            changed = true;
            continue;
        }
        import_key(&ad.data)?;
        peer.gossip = Some(Candidate::new(key, date, &ad.data));
        changed = true;
    }
    if changed {
        write_state(&path, &state)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerView {
    pub fingerprint: String,
    pub source: &'static str,
    pub verified: bool,
    pub conflict: bool,
    pub replacement: Option<String>,
}

pub fn peer_view(identity: &str, contact: &str) -> Result<Option<PeerView>> {
    let state = read_state(&state_path(identity)?)?;
    let contact = address(contact)?;
    let Some(peer) = state.peers.get(&contact) else {
        return Ok(None);
    };
    let (key, source) = if let Some(key) = &peer.verified {
        (key, "Verified")
    } else if !peer.fingerprint.is_empty() {
        (&peer.fingerprint, "Direct")
    } else if let Some(key) = &peer.wkd {
        (&key.fingerprint, "WKD")
    } else if let Some(key) = &peer.gossip {
        (&key.fingerprint, "Gossip")
    } else {
        return Ok(None);
    };
    Ok(Some(PeerView {
        fingerprint: key.clone(),
        source,
        verified: peer.verified.as_ref() == Some(key),
        conflict: peer.conflict,
        replacement: peer.candidate.as_ref().map(|c| c.fingerprint.clone()),
    }))
}

/// Only a user-supplied complete fingerprint can resolve a changed key.
/// Re-read the stored state under lock; a stale dialog cannot approve a new key.
pub(crate) fn verify_peer(identity: &str, contact: &str, entered: &str) -> Result<()> {
    let entered = fingerprint(entered)?;
    let path = state_path(identity)?;
    let contact = address(contact)?;
    let _guard = state_lock(&path)?;
    let mut state = read_state(&path)?;
    let peer = state
        .peers
        .get_mut(&contact)
        .context("no known key for this contact")?;
    if peer.conflict {
        let candidate = peer
            .candidate
            .as_ref()
            .filter(|c| c.fingerprint == entered)
            .context("fingerprint does not match the pending replacement")?;
        let data = candidate.bytes()?;
        ensure!(
            inspect_key(&data)?.as_deref() == Some(entered.as_str()),
            "replacement certificate is invalid"
        );
        import_key(&data)?;
        peer.header_date = candidate.date;
        peer.fingerprint = entered.clone();
        peer.key_digest.clear();
        peer.mutual = false;
        peer.candidate = None;
        peer.conflict = false;
    } else {
        let matches = peer.verified.as_ref() == Some(&entered)
            || peer.fingerprint == entered
            || (peer.fingerprint.is_empty()
                && peer
                    .wkd
                    .as_ref()
                    .or(peer.gossip.as_ref())
                    .is_some_and(|c| c.fingerprint == entered));
        ensure!(matches, "fingerprint does not match the current key");
    }
    peer.verified = Some(entered);
    write_state(&path, &state)
}

/// GnuPG's WKD implementation performs HTTPS discovery. Import into a fresh
/// isolated keyring first; never let a lookup overwrite a known local key.
pub(crate) fn discover_wkd(identity: &str, contact: &str) -> Result<bool> {
    let identity = address(identity)?;
    let contact = address(contact)?;
    if contact == identity {
        return Ok(false);
    }
    let existing = read_state(&state_path(&identity)?)?;
    if existing.peers.get(&contact).is_some_and(|peer| {
        peer.conflict
            || peer.verified.is_some()
            || !peer.fingerprint.is_empty()
            || peer.wkd.is_some()
    }) {
        return Ok(false);
    }
    let home = tempfile::tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700))?;
    }
    let mut cmd = gpg();
    cmd.arg("--homedir").arg(home.path()).args([
        "--auto-key-locate",
        "clear,wkd",
        "--with-colons",
        "--locate-external-keys",
        &contact,
    ]);
    let output = crate::process_safety::run(
        &mut cmd,
        None,
        64 * 1024,
        64 * 1024,
        Duration::from_secs(30),
    );
    let result = (|| -> Result<Option<(String, Vec<u8>)>> {
        let output = output?;
        if !output.status.success() {
            return Ok(None);
        }
        let listings = String::from_utf8(output.stdout)?;
        let primaries = listings.lines().filter(|l| l.starts_with("pub:")).count();
        if primaries != 1 {
            return Ok(None);
        }
        // Ask GnuPG to match the exact address, not a substring or key ID.
        let selector = format!("<{contact}>");
        let mut cmd = gpg();
        cmd.arg("--homedir").arg(home.path()).args([
            "--export-options",
            "export-minimal",
            "--export",
            &selector,
        ]);
        let data = crate::process_safety::run(
            &mut cmd,
            None,
            KEY_LIMIT,
            64 * 1024,
            Duration::from_secs(10),
        )?;
        if !data.status.success() {
            return Ok(None);
        }
        let Some(key) = inspect_key(&data.stdout)? else {
            return Ok(None);
        };
        Ok(Some((key, data.stdout)))
    })();
    let mut cleanup = std::process::Command::new("gpgconf");
    cleanup
        .arg("--homedir")
        .arg(home.path())
        .args(["--kill", "all"]);
    let _ = crate::process_safety::run(&mut cleanup, None, 4096, 4096, Duration::from_secs(5));
    let Some((key, data)) = result? else {
        return Ok(false);
    };
    let path = state_path(&identity)?;
    let _guard = state_lock(&path)?;
    let mut state = read_state(&path)?;
    let peer = state.peers.entry(contact).or_default();
    if peer.conflict
        || peer.verified.is_some()
        || !peer.fingerprint.is_empty()
        || peer.wkd.is_some()
    {
        return Ok(false);
    }
    if peer.protected
        && peer
            .gossip
            .as_ref()
            .is_some_and(|old| old.fingerprint != key)
    {
        peer.conflict = true;
        peer.candidate = Some(Candidate::new(key, chrono::Utc::now().timestamp(), &data));
        write_state(&path, &state)?;
        bail!("WKD key differs from the previously used key; verify the fingerprint");
    }
    import_key(&data)?;
    peer.wkd = Some(Candidate::new(key, chrono::Utc::now().timestamp(), &data));
    write_state(&path, &state)?;
    Ok(true)
}

#[cfg(test)]
mod tests;

pub(crate) fn sender_peer(identity: &str, raw: &[u8]) -> Option<PeerView> {
    let fields = headers(raw)?;
    if fields.iter().filter(|(name, _)| name == "from").count() != 1 {
        return None;
    }
    let msg = mail_parser::MessageParser::new().parse(raw)?;
    let from = msg.from()?;
    let mut addresses = from.mailboxes();
    let contact = addresses.next()?.address()?;
    if addresses.next().is_some() {
        return None;
    }
    peer_view(identity, contact).ok().flatten()
}

pub(crate) fn own_fingerprint(identity: &str, config: &OpenPgpConfig) -> Result<Option<String>> {
    if !config.self_key.is_empty() {
        return Ok(Some(fingerprint(&config.self_key)?));
    }
    Ok(read_state(&state_path(identity)?)?.own)
}
