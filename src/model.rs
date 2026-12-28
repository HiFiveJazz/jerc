use std::{fmt, sync::Arc};

#[derive(
    serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub struct MessageId(pub String);

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The server identity of a cached mailbox and its optional sync checkpoint.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CacheIdentity {
    Imap(u32),
    ImapSynced {
        validity: u32,
        modseq: u64,
        exists: u32,
        next: u32,
        fingerprint: [u8; 32],
    },
    Graph {
        account_id: String,
        mailbox_id: String,
    },
    Jmap {
        account_id: String,
        mailbox_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        email_state: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_state: Option<String>,
    },
}

impl CacheIdentity {
    pub fn uid_validity(&self) -> Option<u32> {
        match self {
            Self::Imap(value) | Self::ImapSynced { validity: value, .. } => Some(*value),
            Self::Jmap { .. } | Self::Graph { .. } => None,
        }
    }

    pub fn generation(&self) -> Self {
        let mut identity = self.clone();
        identity.invalidate_checkpoint();
        identity
    }

    pub fn same_generation(&self, other: &Self) -> bool {
        if let Some(validity) = self.uid_validity() {
            return other.uid_validity() == Some(validity);
        }
        match (self, other) {
            (
                Self::Jmap {
                    account_id: a,
                    mailbox_id: m,
                    ..
                },
                Self::Jmap {
                    account_id: b,
                    mailbox_id: n,
                    ..
                },
            ) | (
                Self::Graph { account_id: a, mailbox_id: m },
                Self::Graph { account_id: b, mailbox_id: n },
            ) => a == b && m == n,
            _ => false,
        }
    }

    pub fn invalidate_checkpoint(&mut self) {
        if let Self::ImapSynced { validity, .. } = self {
            *self = Self::Imap(*validity);
        }
        if let Self::Jmap {
            email_state,
            query_state,
            ..
        } = self
        {
            *email_state = None;
            *query_state = None;
        }
    }

    pub fn is_valid(&self) -> bool {
        match self {
            Self::Imap(v) | Self::ImapSynced { validity: v, .. } => *v != 0,
            Self::Jmap { account_id, mailbox_id, .. }
            | Self::Graph { account_id, mailbox_id } => !account_id.is_empty() && !mailbox_id.is_empty(),
        }
    }

    pub fn accepts(&self, id: &MessageId) -> bool {
        match self {
            Self::Graph { account_id, mailbox_id } => !account_id.is_empty() && !mailbox_id.is_empty()
                && id.0.strip_prefix("graph:").is_some_and(|id| !id.is_empty()),
            Self::Imap(v) | Self::ImapSynced { validity: v, .. } => *v != 0 && id.0.starts_with(&format!("imap-uid:{v}:")),
            Self::Jmap {
                account_id,
                mailbox_id,
                ..
            } => !account_id.is_empty() && !mailbox_id.is_empty() && !id.0.is_empty(),
        }
    }
}

/// RFC 9979 section 3: the three keyword bits encode one flag color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum FlagColor {
    Red = 0,
    Orange = 1,
    Yellow = 2,
    Green = 3,
    Blue = 4,
    Purple = 5,
    Gray = 6,
}

impl FlagColor {
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Purple,
        Self::Gray,
    ];
    pub const KEYWORDS: [&'static str; 3] = ["$MailFlagBit0", "$MailFlagBit1", "$MailFlagBit2"];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Orange => "Orange",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
            Self::Gray => "Gray",
        }
    }

    pub const fn bit(self, index: usize) -> bool {
        (self as u8) & (1 << index) != 0
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MessageFlags(u16);

impl MessageFlags {
    pub const SEEN: u16 = 1 << 0;
    pub const ANSWERED: u16 = 1 << 1;
    pub const FLAGGED: u16 = 1 << 2;
    pub const DELETED: u16 = 1 << 3;
    pub const DRAFT: u16 = 1 << 4;
    pub const FORWARDED: u16 = 1 << 5;
    // Spare bits in the existing serialized u16; old cache entries still decode.
    const COLOR_BITS: [u16; 3] = [1 << 6, 1 << 7, 1 << 8];

    pub fn set_color_keyword(&mut self, keyword: &str) {
        for (index, name) in FlagColor::KEYWORDS.iter().enumerate() {
            if keyword.eq_ignore_ascii_case(name) {
                self.set(Self::COLOR_BITS[index], true);
            }
        }
    }

    pub fn flag_color(self) -> Option<FlagColor> {
        if !self.contains(Self::FLAGGED) {
            return None;
        }
        let mut index = 0;
        for (i, bit) in Self::COLOR_BITS.into_iter().enumerate() {
            if self.contains(bit) {
                index |= 1 << i;
            }
        }
        // 111 is reserved, not a red flag.
        FlagColor::ALL.get(index).copied()
    }

    pub fn set_flag_color(&mut self, color: Option<FlagColor>) {
        self.set(Self::FLAGGED, color.is_some());
        for (index, bit) in Self::COLOR_BITS.into_iter().enumerate() {
            self.set(bit, color.is_some_and(|color| color.bit(index)));
        }
    }

    /// Compare all three color bits, including stale bits on unflagged mail.
    pub fn matches_flag_color(self, color: Option<FlagColor>) -> bool {
        self.contains(Self::FLAGGED) == color.is_some()
            && Self::COLOR_BITS
                .into_iter()
                .enumerate()
                .all(|(index, bit)| {
                    self.contains(bit) == color.is_some_and(|color| color.bit(index))
                })
    }

    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    #[must_use]
    pub const fn contains(self, flag: u16) -> bool {
        self.0 & flag == flag
    }

    pub fn set(&mut self, flag: u16, enabled: bool) {
        if enabled {
            self.0 |= flag;
        } else {
            self.0 &= !flag;
        }
    }

    #[must_use]
    pub fn from_maildir_suffix(suffix: &str) -> Self {
        let mut flags = Self::empty();
        for ch in suffix.chars() {
            match ch {
                'S' => flags.set(Self::SEEN, true),
                'R' => flags.set(Self::ANSWERED, true),
                'F' => flags.set(Self::FLAGGED, true),
                'T' => flags.set(Self::DELETED, true),
                'D' => flags.set(Self::DRAFT, true),
                'P' => flags.set(Self::FORWARDED, true),
                _ => {}
            }
        }
        flags
    }

    #[must_use]
    pub fn to_maildir_suffix(self) -> String {
        let mut out = String::with_capacity(6);
        for (ch, flag) in [
            ('D', Self::DRAFT),
            ('F', Self::FLAGGED),
            ('P', Self::FORWARDED),
            ('R', Self::ANSWERED),
            ('S', Self::SEEN),
            ('T', Self::DELETED),
        ] {
            if self.contains(flag) {
                out.push(ch);
            }
        }
        out
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum MailboxRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Archive,
    Junk,
    Other,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    pub name: String,
    pub role: MailboxRole,
    pub total: usize,
    pub unread: usize,
    /// A displayable last-known count, including zero. It may be cached or
    /// optimistic; freshness is tracked separately by the STATUS queue.
    pub counts_known: bool,
}

impl Mailbox {
    #[must_use]
    pub fn new(name: impl Into<String>, role: MailboxRole) -> Self {
        Self {
            name: name.into(),
            role,
            total: 0,
            unread: 0,
            counts_known: false,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MessageHeaders {
    pub id: MessageId,
    /// Native conversation identity; absent in old caches and other protocols.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip)]
    pub autocrypt_header: Option<String>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Box<[String]>,
    pub from_name: String,
    pub from_address: String,
    /// Recipients actually present in the message headers. Bcc is normally
    /// absent in recipient copies and must never be inferred from the envelope.
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub timestamp: i64,
    pub date_label: Box<str>,
    pub size: u64,
    /// Header-only, conservative hint available before loading the MIME body.
    pub has_attachment_hint: bool,
    /// MIME filenames from IMAP BODYSTRUCTURE, available before fetching body.
    pub attachment_names_hint: Box<[String]>,
}

/// A lightweight message row. All RFC 5322 metadata is immutable and shared
/// across UI, sync hints, warm folders and disk-writer snapshots. Only IMAP
/// flags are independently mutable, so SEEN/FLAGGED changes need no copy.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MessageSummary {
    pub headers: Arc<MessageHeaders>,
    pub flags: MessageFlags,
}

impl std::ops::Deref for MessageSummary {
    type Target = MessageHeaders;

    fn deref(&self) -> &Self::Target {
        &self.headers
    }
}

// Metadata edits are rare (e.g. BODYSTRUCTURE adds attachment hints). Use
// copy-on-write only for these changes; ordinary flag updates do not clone.
impl std::ops::DerefMut for MessageSummary {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.headers)
    }
}

impl MessageSummary {
    #[must_use]
    pub fn unread(&self) -> bool {
        !self.flags.contains(MessageFlags::SEEN)
    }

    /// Prefer the definitive MIME-part count over any header-only hint.
    /// This also overrides stale, speculative hints in already-loaded lists.
    #[must_use]
    pub fn has_attachment(&self, body: Option<&MessageBody>) -> bool {
        body.map_or(self.has_attachment_hint, |body| body.attachment_count > 0)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct HtmlImageCandidate {
    pub source: String,
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlSpanStyle {
    pub foreground: Option<(u8, u8, u8)>,
    pub background: Option<(u8, u8, u8)>,
    pub bold: bool,
    pub italic: bool,
    pub strikeout: bool,
    pub code: bool,
    pub link: Option<String>,
    pub image: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlSpan {
    pub text: String,
    pub style: HtmlSpanStyle,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlLine {
    pub spans: Vec<HtmlSpan>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MessageBody {
    /// Non-persistable OpenPGP placeholder or decrypted body.
    #[serde(default)]
    pub openpgp: bool,
    #[serde(skip)]
    pub signature: crate::openpgp::Signature,
    pub id: MessageId,
    /// Immutable MIME text/plain shared by live and persistent cache snapshots.
    /// Clones of this body retain a reference rather than copying the text.
    pub plain_text: Option<Arc<str>>,
    /// A generated readable plain-text view for HTML-only messages. This keeps
    /// the rich/plain toggle useful even when the sender omitted text/plain.
    pub plain_fallback: Option<Arc<str>>,
    /// Original HTML alternative. Keeping it lets the UI reflow the document
    /// to the actual reader width instead of freezing every message at the
    /// worker's fallback width.
    pub html_source: Option<Arc<str>>,
    /// Plain-string projection of the rich HTML rendering. This is also used
    /// when quoting HTML-only mail in a reply.
    pub html_text: Option<Arc<str>>,
    /// Immutable rich rows are shared across live folder snapshots. Reflow
    /// replaces this Arc for one body without mutating the other snapshots.
    /// Rich terminal representation produced by the worker at a fallback width
    /// and reflowed by reader mode when the actual viewport width changes. Table
    /// borders plus semantic links/emphasis survive into Ratatui.
    pub html_lines: Option<Arc<Vec<HtmlLine>>>,
    /// Human-readable renderer label shown in reader mode.
    pub html_renderer: Option<String>,
    /// Width used to produce html_text/html_lines. A zero value means no rich
    /// layout has been produced yet.
    pub html_render_width: usize,
    pub attachment_count: usize,
    /// MIME attachment names for Gmail-like preview chips under the subject.
    pub attachment_names: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MessagePage {
    pub messages: Vec<MessageSummary>,
    /// Number of newer server-side entries skipped before this page.
    pub offset: usize,
    /// Offset to request for the next older page.
    pub next_offset: usize,
    pub has_more: bool,
}

impl MessageBody {
    #[must_use]
    pub fn display_text(&self, prefer_html: bool) -> &str {
        if prefer_html
            && let Some(html) = self
                .html_text
                .as_deref()
                .filter(|text| !text.trim().is_empty())
        {
            return html;
        }
        if let Some(plain) = self
            .plain_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            return plain;
        }
        if let Some(plain) = self
            .plain_fallback
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            return plain;
        }
        if let Some(html) = self
            .html_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            return html;
        }
        "(message has no displayable text body)"
    }

    #[must_use]
    pub fn has_html_alternative(&self) -> bool {
        self.html_source
            .as_deref()
            .is_some_and(|source| !source.trim().is_empty())
            || self
                .html_text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
    }

    #[must_use]
    pub fn html_links(&self) -> Vec<String> {
        let mut links = Vec::new();
        if let Some(lines) = &self.html_lines {
            for line in lines.iter() {
                for span in &line.spans {
                    if let Some(link) = &span.style.link
                        && !links.iter().any(|existing| existing == link)
                    {
                        links.push(link.clone());
                    }
                }
            }
        }
        links
    }

    /// Return the rendered HTML link that actually occupies the reader cursor
    /// position. This intentionally follows the visible rich-text spans instead
    /// of a separate global link index, so `o` behaves like Vim's gf-style
    /// context action: move the cursor onto a link and open that exact target.
    #[must_use]
    pub fn html_link_at(&self, line_index: usize, column: usize) -> Option<&str> {
        let line = self.html_lines.as_ref()?.get(line_index)?;
        let mut start = 0usize;
        for span in &line.spans {
            let end = start.saturating_add(span.text.chars().count());
            if start <= column && column < end {
                return span.style.link.as_deref();
            }
            start = end;
        }
        None
    }

    #[must_use]
    pub fn html_images(&self) -> Vec<String> {
        self.html_image_candidates()
            .into_iter()
            .map(|image| image.source)
            .collect()
    }

    #[must_use]
    pub fn html_image_candidates(&self) -> Vec<HtmlImageCandidate> {
        // Prefer the original HTML source order over html2text image annotations.
        // html2text intentionally drops many <img> tags whose alt text is empty,
        // which made us skip real header/avatar images and then pick a footer badge
        // or social icon farther down the message instead. Browsers still render
        // those alt-less images, so use the source document as the authority.
        if let Some(html) = self.html_source.as_deref() {
            let images = html_source_image_candidates(html);
            if !images.is_empty() {
                return images;
            }
        }

        // Fallback for synthetic/test bodies where only rich annotations exist.
        let mut images = Vec::new();
        if let Some(lines) = &self.html_lines {
            for line in lines.iter() {
                for span in &line.spans {
                    let Some(source) = span.style.image.as_deref() else {
                        continue;
                    };
                    if !is_remote_image_source(source)
                        || looks_like_tracking_image(source)
                        || images
                            .iter()
                            .any(|existing: &HtmlImageCandidate| existing.source == source)
                    {
                        continue;
                    }
                    images.push(HtmlImageCandidate {
                        source: source.to_owned(),
                        width_px: None,
                        height_px: None,
                    });
                }
            }
        }
        images
    }

    #[must_use]
    pub fn has_plain_view(&self) -> bool {
        self.plain_text
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty())
            || self
                .plain_fallback
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
    }

    #[must_use]
    pub fn plain_is_empty(&self) -> bool {
        !self.has_plain_view()
    }
}

fn html_source_image_candidates(html: &str) -> Vec<HtmlImageCandidate> {
    let mut images = Vec::new();
    let mut image_alts: Vec<Option<String>> = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = html[cursor..].find('<') {
        let start = cursor + relative;
        let Some(relative_end) = html[start..].find('>') else {
            break;
        };
        let end = start + relative_end;
        let tag = &html[start..=end];
        cursor = end.saturating_add(1);

        let trimmed = tag
            .trim_start_matches('<')
            .trim_start()
            .to_ascii_lowercase();
        if !trimmed.starts_with("img")
            || trimmed
                .chars()
                .nth(3)
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':'))
        {
            continue;
        }

        let Some(raw_source) = html_tag_attribute(tag, "src") else {
            continue;
        };
        let source = decode_html_attribute(&raw_source);
        if !is_remote_image_source(&source)
            || looks_like_tracking_image(&source)
            || images
                .iter()
                .any(|existing: &HtmlImageCandidate| existing.source == source)
        {
            continue;
        }

        let style = html_tag_attribute(tag, "style");
        if style.as_deref().is_some_and(html_image_style_is_hidden) {
            continue;
        }

        let attribute_width = html_tag_attribute(tag, "width")
            .as_deref()
            .and_then(parse_css_pixel_value);
        let attribute_height = html_tag_attribute(tag, "height")
            .as_deref()
            .and_then(parse_css_pixel_value);
        let width_px = style
            .as_deref()
            .and_then(|style| css_property_pixels(style, "width"))
            .or(attribute_width);
        let height_px = style
            .as_deref()
            .and_then(|style| css_property_pixels(style, "height"))
            .or(attribute_height);

        // Zero-sized/1px resources are almost always open trackers or layout
        // shims even when the URL itself does not contain a tracker keyword.
        if width_px.is_some_and(|width| width <= 1) || height_px.is_some_and(|height| height <= 1) {
            continue;
        }

        let alt = html_tag_attribute(tag, "alt")
            .map(|alt| decode_html_attribute(&alt).trim().to_owned())
            .filter(|alt| !alt.is_empty());
        images.push(HtmlImageCandidate {
            source,
            width_px,
            height_px,
        });
        image_alts.push(alt);
    }

    // Some marketing headers are assembled from several adjacent image slices
    // carrying the same descriptive alt text. Picking the first source-order
    // image can therefore select a decorative left/right fragment instead of
    // the actual central logo. Within a contiguous run of the same non-empty
    // alt text, move the largest declared image to the front while preserving
    // the order of everything else. Empty-alt runs deliberately stay untouched
    // because those are often meaningful avatar/hero sequences (for example
    // Ko-fi mail) where source order is the best signal we have.
    let mut run_start = 0usize;
    while run_start < images.len() {
        let Some(run_alt) = image_alts[run_start].as_deref() else {
            run_start += 1;
            continue;
        };
        let mut run_end = run_start + 1;
        while run_end < images.len()
            && image_alts[run_end]
                .as_deref()
                .is_some_and(|alt| alt.eq_ignore_ascii_case(run_alt))
        {
            run_end += 1;
        }
        if run_end - run_start > 1 {
            let best = (run_start..run_end)
                .max_by_key(|&index| image_candidate_declared_area(&images[index]))
                .unwrap_or(run_start);
            if best != run_start {
                images[run_start..=best].rotate_right(1);
                image_alts[run_start..=best].rotate_right(1);
            }
        }
        run_start = run_end;
    }

    images
}

fn image_candidate_declared_area(image: &HtmlImageCandidate) -> u64 {
    match (image.width_px, image.height_px) {
        (Some(width), Some(height)) => u64::from(width) * u64::from(height),
        (Some(width), None) => u64::from(width),
        (None, Some(height)) => u64::from(height),
        (None, None) => 0,
    }
}

fn is_remote_image_source(source: &str) -> bool {
    matches!(
        source.split_once(':').map(|(scheme, _)| scheme),
        Some("http" | "https")
    )
}

fn html_image_style_is_hidden(style: &str) -> bool {
    style.split(';').any(|declaration| {
        let Some((name, value)) = declaration.split_once(':') else {
            return false;
        };
        let name = name.trim();
        let value = value.trim().to_ascii_lowercase();
        (name.eq_ignore_ascii_case("display") && value.starts_with("none"))
            || (name.eq_ignore_ascii_case("visibility") && value.starts_with("hidden"))
    })
}

fn html_tag_attribute(tag: &str, wanted: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() {
        while i < bytes.len()
            && (bytes[i].is_ascii_whitespace() || matches!(bytes[i], b'<' | b'/' | b'>'))
        {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
        {
            i += 1;
        }
        if name_start == i {
            i += 1;
            continue;
        }
        let name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let (value_start, value_end) = if matches!(bytes[i], b'"' | b'\'') {
            let quote = bytes[i];
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let end = i;
            i = i.saturating_add(1);
            (start, end)
        } else {
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            (start, i)
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(tag[value_start..value_end].to_owned());
        }
    }
    None
}

fn decode_html_attribute(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&#38;", "&")
        .replace("&#x26;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn parse_css_pixel_value(value: &str) -> Option<u32> {
    let trimmed = value.trim().trim_end_matches("px").trim();
    if trimmed.is_empty() || trimmed.contains('%') || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    let value = trimmed.parse::<f64>().ok()?;
    (value.is_finite() && value > 0.0).then(|| value.round() as u32)
}

fn css_property_pixels(style: &str, property: &str) -> Option<u32> {
    style.split(';').find_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case(property)
            .then(|| parse_css_pixel_value(value))
            .flatten()
    })
}

fn looks_like_tracking_image(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    [
        "/open/",
        "opentracker",
        "tracking/open",
        "pixel",
        "beacon",
        "transparent.gif",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OutgoingAttachment {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

// Require an explicit null or encryption policy in persisted outgoing mail.
fn deserialize_send_policy<'de, D>(
    deserializer: D,
) -> Result<Option<crate::openpgp::OpenPgpConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutgoingMessage {
    /// Snapshot the encryption policy for undo/offline/background sends.
    #[serde(deserialize_with = "deserialize_send_policy")]
    pub openpgp: Option<crate::openpgp::OpenPgpConfig>,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub html_body: Option<String>,
    pub attachments: Vec<OutgoingAttachment>,
    pub custom_headers: Vec<(String, String)>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub folders: bool,
    pub flags: bool,
    pub move_messages: bool,
    pub delete_messages: bool,
    pub server_search: bool,
    pub server_sort: bool,
    pub server_thread: bool,
    pub max_delayed_send: u64,
}

impl Capabilities {
    pub const MAILDIR: Self = Self {
        folders: true,
        flags: true,
        move_messages: true,
        delete_messages: true,
        server_search: false,
        server_sort: false,
        server_thread: false,
        max_delayed_send: 0,
    };

    pub const IMAP_BASIC: Self = Self {
        folders: true,
        flags: true,
        move_messages: true,
        delete_messages: true,
        server_search: true,
        server_sort: false,
        server_thread: false,
        max_delayed_send: 0,
    };
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "model/shared_summary_regression_tests.rs"]
mod shared_summary_regressions;
