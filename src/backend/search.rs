//! Shared syntax for native search. Protocol adapters decide which filters
//! can be evaluated exactly; unsupported filters must never be ignored.
use anyhow::{Context, Result, ensure};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Filter {
    Text(String),
    Field(&'static str, String),
    Attachment,
    Read(bool),
    Starred,
    Date(&'static str, chrono::NaiveDate),
    GmailRaw(String),
}

pub(crate) fn parse(text: &str) -> Result<Vec<Filter>> {
    ensure!(
        text.len() <= 4096 && !text.chars().any(char::is_control),
        "invalid or excessive server search text"
    );
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for ch in text.chars() {
        match ch {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    ensure!(!quoted, "unclosed quote in server search");
    if !word.is_empty() {
        words.push(word);
    }
    let mut filters = Vec::new();
    let mut free = Vec::new();
    for word in words {
        let Some((key, value)) = word.split_once(':') else {
            free.push(word);
            continue;
        };
        let field = match key {
            "from" => Some("from"),
            "to" => Some("to"),
            "cc" => Some("cc"),
            "bcc" => Some("bcc"),
            "subject" => Some("subject"),
            "body" => Some("body"),
            "text" => Some("text"),
            _ => None,
        };
        let filter = if let Some(field) = field {
            ensure!(!value.is_empty(), "empty server search filter");
            Filter::Field(field, value.to_owned())
        } else {
            match (key, value) {
                ("has", "attachment") => Filter::Attachment,
                ("is", "unread") => Filter::Read(false),
                ("is", "read") => Filter::Read(true),
                ("is", "starred") => Filter::Starred,
                ("before" | "after", value) => Filter::Date(
                    if key == "before" { "before" } else { "after" },
                    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                        .context("search date must be YYYY-MM-DD")?,
                ),
                ("gmail", value) => {
                    ensure!(!value.is_empty(), "empty Gmail search");
                    Filter::GmailRaw(value.to_owned())
                }
                ("has" | "is", _) => anyhow::bail!("unsupported server search filter"),
                _ => {
                    free.push(word);
                    continue;
                }
            }
        };
        filters.push(filter);
    }
    if !free.is_empty() {
        filters.push(Filter::Text(free.join(" ")));
    }
    ensure!(!filters.is_empty(), "empty server search");
    Ok(filters)
}

/// UTF-8 search values use byte-counted IMAP literals, not quoted strings.
/// The caller must negotiate LITERAL+ or LITERAL- before sending these.
fn quoted(value: &str, literals: bool) -> Result<String> {
    ensure!(!value.chars().any(char::is_control), "invalid IMAP search string");
    if !value.is_ascii() {
        ensure!(literals && value.len() <= 4096,
            "server does not advertise non-synchronizing UTF-8 search literals");
        return Ok(format!("{{{}+}}\r\n{value}", value.len()));
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

pub(super) fn imap_criteria(text: &str, gmail: bool, literals: bool) -> Result<String> {
    let mut criteria = Vec::new();
    for filter in parse(text)? {
        criteria.push(match filter {
            Filter::Text(value) => format!("TEXT {}", quoted(&value, literals)?),
            Filter::Field(key, value) => {
                format!("{} {}", key.to_ascii_uppercase(), quoted(&value, literals)?)
            }
            Filter::Read(true) => "SEEN".into(),
            Filter::Read(false) => "UNSEEN".into(),
            Filter::Starred => "FLAGGED".into(),
            Filter::Date(key, date) => format!(
                "{} {}",
                if key == "before" { "BEFORE" } else { "SINCE" },
                date.format("%d-%b-%Y")
            ),
            Filter::Attachment if gmail => "X-GM-RAW \"has:attachment\"".into(),
            Filter::Attachment => anyhow::bail!(
                "this IMAP server has no native attachment search; use local filename search"
            ),
            Filter::GmailRaw(value) if gmail => format!("X-GM-RAW {}", quoted(&value, literals)?),
            Filter::GmailRaw(_) => anyhow::bail!("gmail: requires X-GM-EXT-1"),
        });
    }
    Ok(criteria.join(" "))
}

#[cfg(test)]
mod tests;
