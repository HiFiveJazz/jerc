//! Native IMAP threading with bounded metadata. No raw user input is ever
//! interpolated into a command. io-imap 0.12 exposes a byte-exact raw exchange
//! for extensions not represented by its FETCH types (Gmail).
use anyhow::{Context, Result, ensure};
use std::collections::{HashMap, HashSet};

pub(super) const MAX_THREAD_MESSAGES: usize = 20_000;
const MAX_THREAD_REPLY_BYTES: usize = 4 * 1024 * 1024;
const TAG: &str = "jercThread";

pub(super) fn command(body: &str) -> String {
    format!("{TAG} {body}\r\n")
}

/// Raw returns one response per entry, NOT a single concatenated string.
/// Only the expected tagged OK can establish successful completion.
pub(super) fn checked_response(response: &[Vec<u8>]) -> Result<Vec<&str>> {
    let mut bytes = 0usize;
    let mut ok = false;
    let mut lines = Vec::new();
    for line in response {
        bytes = bytes.saturating_add(line.len());
        ensure!(
            bytes <= MAX_THREAD_REPLY_BYTES,
            "IMAP threading response too large"
        );
        let line = std::str::from_utf8(line)
            .context("invalid IMAP threading response")?
            .trim_end_matches(['\r', '\n']);
        if let Some(tail) = line.strip_prefix(TAG).and_then(|s| s.strip_prefix(' ')) {
            ensure!(
                !ok && tail
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("OK")),
                "IMAP threading command rejected"
            );
            ok = true;
        } else if let Some(stripped) = line.strip_prefix("* ") {
            ensure!(!ok, "unexpected response after IMAP threading completion");
            ensure!(
                !stripped
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("BYE")),
                "IMAP connection closed during threading"
            );
            lines.push(line);
        }
    }
    ensure!(ok, "missing IMAP threading completion");
    Ok(lines)
}

pub(super) fn capabilities(lines: &[&str]) -> (bool, bool) {
    let mut references = false;
    let mut gmail = false;
    for line in lines {
        let mut words = line.split_ascii_whitespace();
        if words.next() == Some("*")
            && words
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("CAPABILITY"))
        {
            for word in words {
                references |= word.eq_ignore_ascii_case("THREAD=REFERENCES");
                gmail |= word.eq_ignore_ascii_case("X-GM-EXT-1");
            }
        }
    }
    (references, gmail)
}

/// Flatten each RFC 5256 top-level tree, preserving membership rather than
/// confusing child branches for unrelated conversations. Iterative parsing
/// avoids stack overflow on arbitrarily nested server input.
pub(super) fn references_groups(lines: &[&str]) -> Result<Vec<Vec<u32>>> {
    let mut groups = Vec::new();
    let mut seen = HashSet::new();
    let mut found = false;
    for line in lines {
        let mut words = line.splitn(3, ' ');
        if words.next() != Some("*")
            || !words
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("THREAD"))
        {
            continue;
        }
        ensure!(!found, "duplicate THREAD response");
        found = true;
        let mut depth = 0usize;
        let mut group = Vec::new();
        let mut chars = words.next().unwrap_or("").bytes().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                b'(' => {
                    depth += 1;
                    ensure!(depth <= 1024, "IMAP thread too deeply nested");
                }
                b')' => {
                    ensure!(depth > 0, "unbalanced IMAP thread");
                    depth -= 1;
                    if depth == 0 {
                        ensure!(!group.is_empty(), "empty IMAP thread");
                        groups.push(std::mem::take(&mut group));
                    }
                }
                b'0'..=b'9' => {
                    ensure!(depth > 0, "UID outside IMAP thread");
                    let mut uid = u32::from(ch - b'0');
                    while let Some(next @ b'0'..=b'9') = chars.peek().copied() {
                        chars.next();
                        uid = uid
                            .checked_mul(10)
                            .and_then(|n| n.checked_add(u32::from(next - b'0')))
                            .context("invalid thread UID")?;
                    }
                    ensure!(
                        uid > 0 && seen.insert(uid) && seen.len() <= MAX_THREAD_MESSAGES,
                        "invalid, repeated or excessive thread UID"
                    );
                    group.push(uid);
                }
                b' ' | b'\t' => {}
                _ => anyhow::bail!("malformed IMAP THREAD response"),
            }
        }
        ensure!(depth == 0, "unbalanced IMAP thread");
    }
    // RFC 5256 permits no untagged THREAD response for no matches.
    Ok(groups)
}

/// Only accept FETCH records containing exactly the two requested numeric
/// fields. Unsolicited flag-only updates are ignored, never used as IDs.
pub(super) fn gmail_groups(lines: &[&str]) -> Result<HashMap<u64, Vec<u32>>> {
    gmail_numeric_groups(lines, "X-GM-THRID")
}

pub(super) fn gmail_numeric_groups(lines: &[&str], field: &str) -> Result<HashMap<u64, Vec<u32>>> {
    let mut groups = HashMap::<u64, Vec<u32>>::new();
    let mut seen = HashSet::new();
    for line in lines {
        let words: Vec<_> = line
            .split(|c: char| c.is_ascii_whitespace() || c == '(' || c == ')')
            .filter(|s| !s.is_empty())
            .collect();
        if words.len() < 3
            || words[0] != "*"
            || !words[2].eq_ignore_ascii_case("FETCH")
            || !words.iter().any(|w| w.eq_ignore_ascii_case(field))
        {
            continue;
        }
        ensure!(
            words.len() == 7 && words[1].parse::<u32>().is_ok(),
            "invalid Gmail thread FETCH"
        );
        let mut uid = None;
        let mut thread = None;
        for pair in words[3..].as_chunks::<2>().0 {
            if pair[0].eq_ignore_ascii_case("UID") {
                uid = Some(pair[1].parse::<u32>()?);
            } else if pair[0].eq_ignore_ascii_case(field) {
                thread = Some(pair[1].parse::<u64>()?);
            } else {
                anyhow::bail!("unexpected Gmail thread field");
            }
        }
        let uid = uid.filter(|id| *id > 0).context("missing Gmail UID")?;
        let thread = thread
            .filter(|id| *id > 0)
            .context("missing Gmail thread ID")?;
        ensure!(
            seen.insert(uid) && seen.len() <= MAX_THREAD_MESSAGES,
            "duplicate or excessive Gmail thread UID"
        );
        groups.entry(thread).or_default().push(uid);
    }
    Ok(groups)
}

pub(super) fn search_uids(lines: &[&str]) -> Result<Vec<u32>> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut found = false;
    for line in lines {
        let mut words = line.split_ascii_whitespace();
        if words.next() != Some("*")
            || !words
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("SEARCH"))
        {
            continue;
        }
        ensure!(!found, "duplicate SEARCH response");
        found = true;
        for word in words {
            let uid: u32 = word.parse()?;
            ensure!(
                uid != 0 && seen.insert(uid) && seen.len() <= MAX_THREAD_MESSAGES,
                "invalid or excessive search UID"
            );
            ids.push(uid);
        }
    }
    ensure!(found, "missing Gmail SEARCH response");
    Ok(ids)
}

/// FETCH UID X-GM-MSGID X-GM-LABELS. Labels are data, not commands.
/// Reject literals/unknown fields rather than infer a partial label snapshot.
pub(super) fn gmail_label_snapshot(
    lines: &[&str],
    requested: &HashSet<u32>,
) -> Result<Vec<(u64, Vec<String>)>> {
    #[derive(PartialEq, Eq)]
    enum Token {
        Open,
        Close,
        Atom(String),
        Quoted(String),
    }
    let mut result = Vec::new();
    let mut seen_uids = HashSet::new();
    let mut seen_ids = HashSet::new();
    for line in lines {
        if !line
            .split_ascii_whitespace()
            .nth(2)
            .is_some_and(|s| s.eq_ignore_ascii_case("FETCH"))
            || !line.to_ascii_uppercase().contains("X-GM-LABELS")
        {
            continue;
        }
        let mut tokens = Vec::new();
        let mut input = line.chars().peekable();
        while let Some(ch) = input.next() {
            match ch {
                ' ' | '\t' => continue,
                '(' => tokens.push(Token::Open),
                ')' => tokens.push(Token::Close),
                '"' => {
                    let mut label = String::new();
                    loop {
                        let ch = input.next().context("unterminated Gmail label")?;
                        match ch {
                            '"' => break,
                            '\\' => {
                                let escaped = input.next().context("invalid Gmail label escape")?;
                                ensure!(
                                    matches!(escaped, '"' | '\\'),
                                    "invalid Gmail label escape"
                                );
                                label.push(escaped);
                            }
                            ch if !ch.is_control() => label.push(ch),
                            _ => anyhow::bail!("invalid Gmail label character"),
                        }
                        ensure!(label.len() <= 512, "Gmail label too large");
                    }
                    tokens.push(Token::Quoted(label));
                }
                ch if !ch.is_control() && ch != '{' && ch != '}' => {
                    let mut atom = String::from(ch);
                    while let Some(&next) = input.peek() {
                        if next.is_ascii_whitespace() || matches!(next, '(' | ')') {
                            break;
                        }
                        ensure!(
                            !next.is_control() && !matches!(next, '{' | '}' | '"'),
                            "invalid Gmail label atom"
                        );
                        atom.push(input.next().expect("peeked character"));
                        ensure!(atom.len() <= 512, "Gmail label atom too large");
                    }
                    tokens.push(Token::Atom(atom));
                }
                _ => anyhow::bail!("unsupported Gmail label response"),
            }
            ensure!(tokens.len() <= 144, "too many Gmail labels");
        }
        let [
            Token::Atom(star),
            Token::Atom(seq),
            Token::Atom(fetch),
            Token::Open,
            tail @ ..,
            Token::Close,
        ] = tokens.as_slice()
        else {
            anyhow::bail!("invalid Gmail label FETCH");
        };
        ensure!(
            star == "*" && seq.parse::<u32>().is_ok() && fetch.eq_ignore_ascii_case("FETCH"),
            "invalid Gmail label FETCH prefix"
        );
        let mut fields = tail.iter();
        let mut uid = None;
        let mut global = None;
        let mut labels = None;
        while let Some(field) = fields.next() {
            let Token::Atom(field) = field else {
                anyhow::bail!("invalid Gmail label FETCH field");
            };
            if field.eq_ignore_ascii_case("UID") || field.eq_ignore_ascii_case("X-GM-MSGID") {
                let Some(Token::Atom(value)) = fields.next() else {
                    anyhow::bail!("missing Gmail message identity");
                };
                if field.eq_ignore_ascii_case("UID") {
                    ensure!(
                        uid.replace(value.parse::<u32>()?).is_none(),
                        "duplicate Gmail UID"
                    );
                } else {
                    ensure!(
                        global.replace(value.parse::<u64>()?).is_none(),
                        "duplicate Gmail message ID"
                    );
                }
            } else if field.eq_ignore_ascii_case("X-GM-LABELS") {
                ensure!(
                    labels.is_none() && fields.next() == Some(&Token::Open),
                    "invalid Gmail label list"
                );
                let mut list = Vec::new();
                loop {
                    match fields.next() {
                        Some(Token::Atom(label) | Token::Quoted(label)) => {
                            ensure!(
                                !label.is_empty() && list.len() < 128 && !list.contains(label),
                                "invalid or duplicate Gmail label"
                            );
                            list.push(label.clone());
                        }
                        Some(Token::Close) => break,
                        _ => anyhow::bail!("unsupported Gmail label list"),
                    }
                }
                list.sort_unstable();
                labels = Some(list);
            } else {
                anyhow::bail!("unexpected Gmail label FETCH field");
            }
        }
        let uid = uid.context("missing Gmail UID")?;
        let global = global.context("missing Gmail message ID")?;
        ensure!(
            requested.contains(&uid)
                && seen_uids.insert(uid)
                && global != 0
                && seen_ids.insert(global),
            "unexpected Gmail message identity"
        );
        result.push((global, labels.context("missing Gmail labels")?));
    }
    ensure!(&seen_uids == requested, "incomplete Gmail label snapshot");
    result.sort_unstable_by_key(|(id, _)| *id);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gmail_label_snapshot_requires_complete_uid_identity_and_preserves_quoted_labels() {
        let requested = HashSet::from([4]);
        let lines =
            [r#"* 1 FETCH (UID 4 X-GM-MSGID 99 X-GM-LABELS (\Inbox "Work (2026)" Project))"#];
        assert_eq!(
            gmail_label_snapshot(&lines, &requested).unwrap(),
            vec![(
                99u64,
                vec![
                    "Project".to_owned(),
                    "Work (2026)".to_owned(),
                    "\\Inbox".to_owned()
                ]
            )]
        );
        assert!(gmail_label_snapshot(&lines, &HashSet::from([5])).is_err());
        assert!(
            gmail_label_snapshot(
                &["* 1 FETCH (UID 4 X-GM-MSGID 99 X-GM-LABELS ({8}))"],
                &requested
            )
            .is_err()
        );
    }

    #[test]
    fn nested_rfc_groups_and_invalid_responses() {
        assert_eq!(
            references_groups(&["* THREAD (2)(3 6 (4 23)(44 7 96))"]).unwrap(),
            vec![vec![2], vec![3, 6, 4, 23, 44, 7, 96]]
        );
        for invalid in [
            "* THREAD (1)(1)",
            "* THREAD (0)",
            "* THREAD (2",
            "* THREAD 3",
            "* THREAD (4294967296)",
        ] {
            assert!(references_groups(&[invalid]).is_err());
        }
    }
    #[test]
    fn gmail_ids_are_unsigned_64_bit_and_field_order_independent() {
        let groups = gmail_groups(&[
            "* 1 FETCH (UID 42 X-GM-THRID 18446744073709551615)",
            "* 2 FETCH (X-GM-THRID 18446744073709551615 UID 43)",
            "* 3 FETCH (FLAGS (\\Seen))",
        ])
        .unwrap();
        assert_eq!(groups[&u64::MAX], vec![42, 43]);
        assert!(gmail_groups(&["* 1 FETCH (UID 42 X-GM-THRID 0)"]).is_err());
        assert_eq!(search_uids(&["* SEARCH 42 43"]).unwrap(), vec![42, 43]);
    }
    #[test]
    fn raw_completion_is_not_inferred_from_untagged_data() {
        assert!(checked_response(&[b"* THREAD (1)\r\n".to_vec()]).is_err());
        assert!(checked_response(&[b"jercThread NO rejected\r\n".to_vec()]).is_err());
        let response = vec![
            b"* CAPABILITY IMAP4rev1 thread=references X-GM-EXT-1\r\n".to_vec(),
            b"jercThread OK done\r\n".to_vec(),
        ];
        assert_eq!(
            capabilities(&checked_response(&response).unwrap()),
            (true, true)
        );
    }
}
