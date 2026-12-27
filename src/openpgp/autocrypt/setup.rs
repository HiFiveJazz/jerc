//! Autocrypt Level 1 device migration. Only explicit user actions export or
//! import secret material. A setup code travels to GnuPG via stdin, not argv.
use super::*;
use crate::model::{OutgoingAttachment, OutgoingMessage};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};

const SETUP_LIMIT: usize = 64 * 1024;
const MESSAGE_BEGIN: &str = "-----BEGIN PGP MESSAGE-----";
const MESSAGE_END: &str = "-----END PGP MESSAGE-----";
const KEY_BEGIN: &str = "-----BEGIN PGP PRIVATE KEY BLOCK-----";
const KEY_END: &str = "-----END PGP PRIVATE KEY BLOCK-----";

fn setup_code() -> Result<String> {
    let rng = SystemRandom::new();
    let mut code = String::with_capacity(44);
    let mut digits = 0usize;
    while digits < 36 {
        let mut random = [0u8; 48];
        rng.fill(&mut random)
            .map_err(|_| anyhow::anyhow!("setup code randomness unavailable"))?;
        for b in random {
            if b >= 250 {
                continue;
            }
            if digits != 0 && digits.is_multiple_of(4) {
                code.push('-');
            }
            code.push(char::from(b'0' + b % 10));
            digits += 1;
            if digits == 36 {
                break;
            }
        }
    }
    Ok(code)
}

fn armor_block<'a>(raw: &'a [u8], begin: &str, end: &str) -> Result<&'a str> {
    ensure!(
        raw.len() <= SETUP_LIMIT,
        "Autocrypt Setup Message exceeds size limit"
    );
    let text = std::str::from_utf8(raw).context("invalid setup armor")?;
    let start = text.find(begin).context("missing setup armor")?;
    let finish = text[start..]
        .find(end)
        .context("unterminated setup armor")?
        + start
        + end.len();
    Ok(&text[start..finish])
}

fn add_armor_header(armor: &str, begin: &str, header: &str) -> Result<String> {
    let tail = armor.strip_prefix(begin).context("invalid setup armor")?;
    let tail = tail
        .strip_prefix("\r\n")
        .or_else(|| tail.strip_prefix('\n'))
        .context("invalid setup armor")?;
    Ok(format!("{begin}\n{header}\n{tail}\n"))
}

fn armor_bytes(armor: &str) -> Result<Vec<u8>> {
    let mut lines = armor.lines().skip(1);
    for line in &mut lines {
        if line.trim().is_empty() {
            break;
        }
        ensure!(line.contains(':'), "malformed setup armor");
    }
    let mut encoded = String::new();
    for line in lines {
        if line.starts_with("-----END ") || line.starts_with('=') {
            break;
        }
        encoded.push_str(line.trim());
    }
    let bytes = STANDARD.decode(encoded)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= SETUP_LIMIT,
        "invalid setup packet size"
    );
    Ok(bytes)
}

// Walk packet framing, including partial lengths produced by streaming GnuPG.
// Check the expected sequence before invoking GnuPG so a malformed setup
// cannot use an available public-key decryption key instead of the code.
fn packets(mut bytes: &[u8]) -> Option<Vec<(u8, Vec<u8>)>> {
    fn take<'a>(data: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
        let (head, tail) = data.split_at_checked(count)?;
        *data = tail;
        Some(head)
    }
    let mut result = Vec::new();
    while !bytes.is_empty() {
        let header = take(&mut bytes, 1)?[0];
        if header & 0x80 == 0 || result.len() >= 8 {
            return None;
        }
        let mut body = Vec::new();
        let tag = if header & 0x40 != 0 {
            loop {
                let n = take(&mut bytes, 1)?[0];
                let (length, partial) = match n {
                    0..=191 => (n as usize, false),
                    192..=223 => (
                        ((n as usize - 192) << 8) + take(&mut bytes, 1)?[0] as usize + 192,
                        false,
                    ),
                    224..=254 => (1usize.checked_shl((n & 31) as u32)?, true),
                    255 => (
                        u32::from_be_bytes(take(&mut bytes, 4)?.try_into().ok()?) as usize,
                        false,
                    ),
                };
                if length > SETUP_LIMIT - body.len() {
                    return None;
                }
                body.extend_from_slice(take(&mut bytes, length)?);
                if !partial {
                    break;
                }
            }
            header & 63
        } else {
            let count = match header & 3 {
                0 => 1,
                1 => 2,
                2 => 4,
                _ => return None,
            };
            let length = take(&mut bytes, count)?
                .iter()
                .fold(0usize, |n, b| (n << 8) | usize::from(*b));
            if length > SETUP_LIMIT {
                return None;
            }
            body.extend_from_slice(take(&mut bytes, length)?);
            (header >> 2) & 15
        };
        if body.is_empty() {
            return None;
        }
        result.push((tag, body));
    }
    Some(result)
}

fn symmetric_only(armor: &str) -> Result<()> {
    let bytes = armor_bytes(armor)?;
    let p = packets(&bytes).context("invalid setup packet framing")?;
    ensure!(
        p.len() == 2
            && p[0].0 == 3
            && p[1].0 == 18
            && p[0].1.len() >= 13
            && p[0].1[0] == 4
            && matches!(p[0].1[1], 7 | 9)
            && p[0].1[2] == 3
            && p[1].1.first() == Some(&1),
        "Setup Message requires salted, iterated AES encryption and integrity protection"
    );
    Ok(())
}

fn secret_profile(armor: &str) -> Result<()> {
    let bytes = armor_bytes(armor)?;
    let p = packets(&bytes).context("invalid secret key packet framing")?;
    ensure!(
        p.iter().map(|p| p.0).eq([5, 13, 2, 7, 2]),
        "Setup Message requires one minimal transferable secret key"
    );
    Ok(())
}

fn code_input(code: &str, payload: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        !code.is_empty() && code.len() <= 256 && !code.contains(['\r', '\n', '\0']),
        "invalid setup code"
    );
    let mut input = Vec::with_capacity(code.len() + payload.len() + 1);
    input.extend_from_slice(code.as_bytes());
    input.push(b'\n');
    input.extend_from_slice(payload);
    Ok(input)
}

fn symmetric(args: &[&str], code: &str, payload: &[u8]) -> Result<crate::process_safety::Output> {
    let mut cmd = gpg();
    cmd.args([
        "--no-symkey-cache",
        "--pinentry-mode",
        "loopback",
        "--passphrase-fd",
        "0",
    ])
    .args(args);
    let mut input = code_input(code, payload)?;
    let output = crate::process_safety::run(
        &mut cmd,
        Some(&input),
        SETUP_LIMIT,
        64 * 1024,
        Duration::from_secs(120),
    );
    input.fill(0);
    output
}

fn setup_message(identity: &str, encrypted: &[u8]) -> OutgoingMessage {
    OutgoingMessage {
        openpgp: None, from: identity.to_owned(), to: identity.to_owned(),
        cc: String::new(), bcc: String::new(), subject: "Autocrypt Setup Message".into(),
        body: "This message transfers your Autocrypt secret key to another email client. Keep the setup code separate from this message.".into(),
        html_body: None,
        attachments: vec![OutgoingAttachment {
            filename: "autocrypt-setup-message.asc".into(),
            content_type: "application/autocrypt-setup".into(), data: encrypted.to_vec(),
        }],
        custom_headers: vec![("Autocrypt-Setup-Message".into(), "v1".into())],
        in_reply_to: None, references: Vec::new(),
    }
}

/// Do not implicitly generate a key here: device transfer must export an
/// existing identity, not a new identity that cannot decrypt older messages.
pub fn create(sender: &str, config: &OpenPgpConfig) -> Result<(OutgoingMessage, String)> {
    ensure!(config.autocrypt_enabled(), "enable Autocrypt first");
    let identity = address(sender)?;
    let path = state_path(&identity)?;
    let _guard = state_lock(&path)?;
    let state = read_state(&path)?;
    let key = if config.self_key.is_empty() {
        state
            .own
            .context("send your first Autocrypt message before creating a setup message")?
    } else {
        fingerprint(&config.self_key)?
    };
    export_key(&key)?;
    // GPG can export a stub for non-exportable smartcard keys. Require
    // locally available secret material, not a token serial or missing key.
    let listing = run_gpg(
        &["--with-colons", "--with-secret", "--list-keys", &key],
        None,
    )?;
    ensure!(listing.status.success(), "cannot inspect setup key");
    let records: Vec<_> = std::str::from_utf8(&listing.stdout)?
        .lines()
        .filter(|line| line.starts_with("pub:") || line.starts_with("sub:"))
        .collect();
    ensure!(
        records.len() == 2
            && records
                .iter()
                .all(|line| line.split(':').nth(14) == Some("+")),
        "setup requires exportable local primary and encryption keys; smartcard keys cannot be migrated"
    );
    let mut secret = run_gpg(
        &[
            "--armor",
            "--export-options",
            "export-minimal",
            "--export-secret-keys",
            &key,
        ],
        None,
    )?;
    ensure!(
        secret.status.success(),
        "secret key export failed (hardware-backed keys cannot be exported)"
    );
    let armored = armor_block(&secret.stdout, KEY_BEGIN, KEY_END)?;
    secret_profile(armored)?;
    let pref = if config.prefer_encrypt {
        "mutual"
    } else {
        "nopreference"
    };
    let mut payload = add_armor_header(
        armored,
        KEY_BEGIN,
        &format!("Autocrypt-Prefer-Encrypt: {pref}"),
    )?
    .into_bytes();
    secret.stdout.fill(0);
    let code = setup_code()?;
    let encrypted = symmetric(
        &[
            "--armor",
            "--cipher-algo",
            "AES256",
            "--s2k-mode",
            "3",
            "--s2k-digest-algo",
            "SHA256",
            "--symmetric",
        ],
        &code,
        &payload,
    );
    payload.fill(0);
    let encrypted = encrypted?;
    ensure!(encrypted.status.success(), "setup encryption failed");
    let armor = armor_block(&encrypted.stdout, MESSAGE_BEGIN, MESSAGE_END)?;
    symmetric_only(armor)?;
    let armor = add_armor_header(armor, MESSAGE_BEGIN, "Passphrase-Format: numeric9x4")?;
    Ok((setup_message(&identity, armor.as_bytes()), code))
}

fn setup_payload(identity: &str, raw: &[u8]) -> Result<Vec<u8>> {
    ensure!(raw.len() <= 128 * 1024, "setup message too large");
    let fields = headers(raw).context("invalid setup headers")?;
    for name in ["from", "to", "autocrypt-setup-message"] {
        ensure!(
            fields.iter().filter(|(n, _)| n == name).count() == 1,
            "ambiguous setup headers"
        );
    }
    ensure!(
        fields
            .iter()
            .any(|(n, v)| n == "autocrypt-setup-message" && v == "v1"),
        "not a version 1 Autocrypt Setup Message"
    );
    let message = mail_parser::MessageParser::new()
        .parse(raw)
        .context("invalid setup MIME")?;
    for field in [message.from(), message.to()] {
        let field = field.context("missing setup address")?;
        let mut list = field.mailboxes();
        let addr = list
            .next()
            .and_then(|m| m.address())
            .context("missing setup address")?;
        ensure!(
            address(addr)? == identity && list.next().is_none(),
            "setup must be self-addressed"
        );
    }
    ensure!(
        message.cc().is_none() && message.bcc().is_none(),
        "setup must have no other recipients"
    );
    let root = message.root_part();
    ensure!(
        root.is_content_type("multipart", "mixed"),
        "invalid setup MIME"
    );
    let mut parts = root.children();
    ensure!(parts.len() == 2, "invalid setup MIME parts");
    let description = parts.next().context("missing setup description")?;
    ensure!(
        description.is_content_type("text", "plain")
            || description.is_content_type("text", "html")
            || description.is_content_type("multipart", "alternative"),
        "invalid setup description"
    );
    let part = parts.next().context("missing setup payload")?;
    ensure!(
        part.is_content_type("application", "autocrypt-setup"),
        "invalid setup attachment type"
    );
    let (decoded, problems) = part.decoded_checked();
    ensure!(problems.is_empty(), "malformed setup encoding");
    let armor = armor_block(&decoded, MESSAGE_BEGIN, MESSAGE_END)?;
    symmetric_only(armor)?;
    Ok(format!("{armor}\n").into_bytes())
}

fn inspect_secret(armor: &str, identity: &str) -> Result<String> {
    secret_profile(armor)?;
    let output = run_gpg(
        &[
            "--with-colons",
            "--import-options",
            "show-only",
            "--dry-run",
            "--import",
        ],
        Some(armor.as_bytes()),
    )?;
    ensure!(output.status.success(), "invalid setup secret key");
    let listing = std::str::from_utf8(&output.stdout)?;
    let mut primary = false;
    let mut key = None;
    let mut uid_matches = false;
    let mut encryption = false;
    for line in listing.lines() {
        let fields: Vec<_> = line.split(':').collect();
        match fields.first().copied() {
            Some("sec" | "pub") => {
                ensure!(!primary, "multiple setup keys");
                ensure!(
                    !fields
                        .get(1)
                        .is_some_and(|v| matches!(*v, "r" | "e" | "d" | "i")),
                    "setup primary key is unusable"
                );
                primary = true;
            }
            Some("fpr") if primary && key.is_none() => {
                key = fields.get(9).and_then(|s| fingerprint(s).ok())
            }
            Some("ssb" | "sub") => {
                encryption |= fields.get(11).is_some_and(|v| v.contains('e'))
                    && !fields
                        .get(1)
                        .is_some_and(|v| matches!(*v, "r" | "e" | "d" | "i"));
            }
            Some("uid") => {
                if let Some(uid) = fields.get(9)
                    && let Ok(mailbox) = uid.parse::<lettre::message::Mailbox>()
                {
                    uid_matches |= address(mailbox.email.as_ref()).is_ok_and(|a| a == identity);
                }
            }
            _ => {}
        }
    }
    ensure!(
        uid_matches && encryption,
        "setup key does not match account address or has no usable encryption subkey"
    );
    key.context("missing setup fingerprint")
}

/// Import only after the code was used and authenticated by integrity checks.
/// The caller applies the recovered preference to its own account config.
pub fn import(sender: &str, config: &OpenPgpConfig, raw: &[u8], code: &str) -> Result<bool> {
    ensure!(config.autocrypt_enabled(), "enable Autocrypt first");
    let identity = address(sender)?;
    let payload = setup_payload(&identity, raw)?;
    let mut decrypted = symmetric(&["--decrypt"], code, &payload)?;
    let status = std::str::from_utf8(&decrypted.stderr).unwrap_or("");
    ensure!(
        decrypted.status.success()
            && [
                "NEED_PASSPHRASE_SYM",
                "DECRYPTION_OKAY",
                "GOODMDC",
                "END_DECRYPTION"
            ]
            .iter()
            .all(|name| status.lines().any(|line| line
                .strip_prefix("[GNUPG:] ")
                .is_some_and(|s| s.split_ascii_whitespace().next() == Some(*name)))),
        "setup code incorrect or integrity check failed"
    );
    let armor = armor_block(&decrypted.stdout, KEY_BEGIN, KEY_END)?;
    ensure!(
        decrypted.stdout.starts_with(KEY_BEGIN.as_bytes()),
        "unexpected setup secret key payload"
    );
    let key = inspect_secret(armor, &identity)?;
    let preference = armor
        .lines()
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .any(|line| line.trim() == "Autocrypt-Prefer-Encrypt: mutual");
    let path = state_path(&identity)?;
    let _guard = state_lock(&path)?;
    let mut state = read_state(&path)?;
    let configured = (!config.self_key.is_empty())
        .then(|| fingerprint(&config.self_key))
        .transpose()?;
    ensure!(
        configured.as_ref().is_none_or(|k| k == &key)
            && state.own.as_ref().is_none_or(|k| k == &key),
        "setup key differs from existing account identity; refusing replacement"
    );
    let imported = run_gpg(
        &["--import-options", "import-minimal", "--import"],
        Some(armor.as_bytes()),
    );
    decrypted.stdout.fill(0);
    ensure!(imported?.status.success(), "setup secret key import failed");
    export_key(&key)?;
    state.own = Some(key);
    write_state(&path, &state)?;
    Ok(preference)
}

#[cfg(test)]
mod tests;
