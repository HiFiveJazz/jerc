//! Local, account-independent contacts. No network API or additional crate.
//! The book is bounded; learned senders never replace a name explicitly saved
//! by the user. Only contact details (not message bodies) are persisted.
use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const MAX_CONTACTS: usize = 4_000;
pub const MAX_SUGGESTIONS: usize = 6;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Contact {
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub saved: bool,
    #[serde(default)]
    pub favorite: bool,
}

impl Contact {
    pub fn display(&self) -> String {
        if self.name.is_empty() {
            return self.email.clone();
        }
        let quoted = self
            .name
            .chars()
            .any(|c| matches!(c, ',' | '"' | '<' | '>' | ';' | '(' | ')' | '\\'))
            || self.name.starts_with(' ')
            || self.name.ends_with(' ');
        let label = if quoted {
            format!(
                "\"{}\"",
                self.name.replace('\\', "\\\\").replace('"', "\\\"")
            )
        } else {
            self.name.clone()
        };
        format!("{label} <{}>", self.email)
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ContactBook {
    #[serde(default)]
    pub entries: Vec<Contact>,
}

impl ContactBook {
    /// Expose the user's own configured sender identities in recipient search.
    /// These are derived in memory at startup, without contacting providers
    /// or automatically changing contacts.json. Existing saved names win.
    pub fn include_account_identities(&mut self, accounts: &[crate::config::AccountConfig]) {
        for account in accounts {
            let identity = crate::outgoing::sender_from_account(account);
            if let Ok(mailbox) = identity.parse::<lettre::message::Mailbox>() {
                let email = mailbox.email.to_string();
                if self
                    .find(&email)
                    .is_none_or(|index| !self.entries[index].saved)
                {
                    let name = mailbox.name.unwrap_or_else(|| account.name.clone());
                    let _ = self.upsert(&name, &email, true);
                }
            }
        }
    }

    pub fn default_path() -> PathBuf {
        crate::paths::data_dir()
            .or_else(crate::paths::config_dir)
            .unwrap_or_else(|| PathBuf::from(".").join("jerc"))
            .join("contacts.json")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let contents = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let book: Self = serde_json::from_slice(&contents)
            .with_context(|| format!("invalid contacts in {}", path.display()))?;
        if book.entries.len() > MAX_CONTACTS {
            anyhow::bail!("contacts file exceeds {MAX_CONTACTS} entries; refusing to truncate it");
        }
        Ok(book)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .context("contacts path has no parent directory")?;
        // Do not replace the file when a batch ends up with identical contents.
        // Also preserve a file that became invalid after startup.
        if path.try_exists()? && Self::load(path)?.entries == self.entries {
            return Ok(());
        }
        std::fs::create_dir_all(parent).context("create contacts directory")?;
        // NamedTempFile uses private permissions and a unique name. Persist is
        // an atomic same-directory rename, so a crash cannot truncate the book.
        let mut temp =
            tempfile::NamedTempFile::new_in(parent).context("create contacts temp file")?;
        write_contact_json(&mut temp, self)?;
        temp.as_file().sync_all()?;
        temp.persist(path).context("replace contacts file")?;
        Ok(())
    }

    pub fn find(&self, email: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.email.eq_ignore_ascii_case(email))
    }

    pub fn upsert(&mut self, name: &str, email: &str, saved: bool) -> Result<bool> {
        let email = email.trim();
        let name = name.trim();
        let existing = self.find(email);
        // Automatic learning fills missing names, but conflicting aliases in
        // repeated envelopes must not churn the book or overwrite user edits.
        if !saved
            && let Some(index) = existing
            && (self.entries[index].saved
                || !self.entries[index].name.is_empty()
                || name.is_empty())
        {
            return Ok(false);
        }
        if email.len() > 320
            || name.len() > 200
            || email.chars().any(char::is_control)
            || name.chars().any(char::is_control)
            || email.parse::<lettre::Address>().is_err()
        {
            anyhow::bail!("enter a valid email address and a name without control characters");
        }
        if let Some(index) = existing {
            let contact = &mut self.entries[index];
            if contact.name == name && contact.saved == (contact.saved || saved) {
                return Ok(false);
            }
            contact.name = name.to_owned();
            contact.saved |= saved;
            return Ok(true);
        }
        if self.entries.len() >= MAX_CONTACTS {
            if let Some(index) = self
                .entries
                .iter()
                .position(|contact| !contact.saved && !contact.favorite)
            {
                self.entries.remove(index);
            } else {
                anyhow::bail!("contact book is full");
            }
        }
        self.entries.push(Contact {
            name: name.to_owned(),
            email: email.to_owned(),
            saved,
            favorite: false,
        });
        Ok(true)
    }

    pub fn edit(&mut self, original: Option<&str>, name: &str, email: &str) -> Result<()> {
        let email = email.trim();
        if let Some(existing) = self.find(email)
            && original.is_none_or(|old| !self.entries[existing].email.eq_ignore_ascii_case(old))
        {
            anyhow::bail!("that email address is already in your contacts");
        }
        if let Some(old) = original
            && let Some(index) = self.find(old)
        {
            // Validate before replacing the original contact.
            let mut trial = Self::default();
            trial.upsert(name, email, true)?;
            let favorite = self.entries[index].favorite;
            self.entries[index] = Contact {
                name: name.trim().to_owned(),
                email: email.to_owned(),
                saved: true,
                favorite,
            };
            return Ok(());
        }
        self.upsert(name, email, true)?;
        Ok(())
    }

    pub fn filtered(&self, query: &str) -> Vec<usize> {
        let mut items: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, contact)| match_score(query, contact).map(|score| (index, score)))
            .collect();
        items.sort_by(|(ia, sa), (ib, sb)| {
            let a = &self.entries[*ia];
            let b = &self.entries[*ib];
            sb.cmp(sa)
                .then_with(|| b.favorite.cmp(&a.favorite))
                .then_with(|| b.saved.cmp(&a.saved))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.email.cmp(&b.email))
        });
        items.into_iter().map(|(i, _)| i).collect()
    }

    pub fn suggest(&self, query: &str, excluded: &HashSet<String>) -> Vec<usize> {
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let query_len = query.chars().count();
        let short_prefix = (query_len <= 2).then(|| query.to_lowercase());
        self.filtered(query)
            .into_iter()
            .filter(|&i| {
                let contact = &self.entries[i];
                if excluded.contains(&contact.email.to_ascii_lowercase()) {
                    return false;
                }
                // One letter is only enough for explicitly saved/favorite
                // contacts. For one or two letters, require a name or email
                // local-part prefix; fuzzy matching across the email domain
                // otherwise makes "ja" match "john@example.org".
                if let Some(prefix) = &short_prefix {
                    if query_len == 1 && !(contact.saved || contact.favorite) {
                        return false;
                    }
                    let matches_word = |text: &str| {
                        text.split(|ch: char| !ch.is_alphanumeric())
                            .any(|word| word.to_lowercase().starts_with(prefix))
                    };
                    return matches_word(&contact.name)
                        || matches_word(contact.email.split('@').next().unwrap_or_default());
                }
                true
            })
            .take(MAX_SUGGESTIONS)
            .collect()
    }
}

fn write_contact_json<W: Write>(sink: W, book: &ContactBook) -> Result<()> {
    let mut writer = BufWriter::with_capacity(64 * 1024, sink);
    serde_json::to_writer_pretty(&mut writer, book).context("serialize contacts")?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

fn match_score(query: &str, contact: &Contact) -> Option<i32> {
    if query.trim().is_empty() {
        return Some(0);
    }
    let needle = query.trim().to_lowercase();
    let name = contact.name.to_lowercase();
    let email = contact.email.to_lowercase();
    if email == needle {
        return Some(200);
    }
    if name == needle {
        return Some(180);
    }
    if name.starts_with(&needle) {
        return Some(160);
    }
    if email.starts_with(&needle) {
        return Some(140);
    }
    if name.contains(&needle) {
        return Some(120);
    }
    if email.contains(&needle) {
        return Some(100);
    }
    let fuzzy = |haystack: &str| {
        let mut chars = haystack.chars();
        needle.chars().all(|n| chars.by_ref().any(|c| c == n))
    };
    if fuzzy(&name) || fuzzy(&email) {
        Some(25)
    } else {
        None
    }
}

/// Return the range of the recipient currently under the editor cursor. Commas
/// inside quoted names or angle-bracket addresses are not separators.
pub fn recipient_segment(text: &str, char_cursor: usize) -> (usize, usize) {
    let cursor = char_cursor.min(text.chars().count());
    let mut quoted = false;
    let mut escaped = false;
    let mut angle = false;
    let mut start = 0usize;
    let mut boundaries = Vec::new();
    for (offset, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' if !quoted && !angle => {
                boundaries.push((start, offset));
                start = offset + 1;
            }
            _ => {}
        }
    }
    boundaries.push((start, text.len()));
    let cursor_byte = char_to_byte(text, cursor);
    let chosen = boundaries
        .iter()
        .position(|(_, end)| cursor_byte <= *end)
        .unwrap_or(boundaries.len().saturating_sub(1));
    boundaries[chosen]
}

pub fn recipient_query(text: &str, cursor: usize) -> String {
    let (start, end) = recipient_segment(text, cursor);
    text[start..end].trim().to_owned()
}

pub fn char_to_byte(text: &str, char_index: usize) -> usize {
    crate::app::vim::byte_offset(text, char_index)
}

pub fn replace_recipient(text: &mut String, cursor: usize, contact: &Contact) -> usize {
    replace_recipients(text, cursor, &[contact])
}

/// Replace the active recipient with one or more contacts, leaving other
/// comma-separated recipients intact. Useful for inserting a visual/marked
/// range from the contacts manager without discarding To/Cc/Bcc text.
pub fn replace_recipients(text: &mut String, cursor: usize, contacts: &[&Contact]) -> usize {
    if contacts.is_empty() {
        return cursor;
    }
    let (start, end) = recipient_segment(text, cursor);
    let mut formatted = contacts
        .iter()
        .map(|contact| contact.display())
        .collect::<Vec<_>>()
        .join(", ");
    // The segment starts immediately after a separator comma, so replacing it
    // also removes any existing indentation. Restore exactly one space.
    if start != 0 {
        formatted.insert(0, ' ');
    }
    text.replace_range(start..end, &formatted);
    let pos = start + formatted.len();
    if pos == text.len() {
        text.push_str(", ");
    }
    let mut new_cursor = text[..pos].chars().count();
    if text[pos..].starts_with(", ") && pos + 2 == text.len() {
        new_cursor += 2;
    }
    new_cursor
}

/// Parse a list of already complete addresses without splitting quoted commas.
/// Used only for contact discovery and duplicate suggestion filtering.
pub fn recipients(text: &str) -> Vec<(String, String)> {
    let mut output = Vec::new();
    let mut position = 0;
    while position < text.len() {
        let segment = &text[position..];
        let (start, end) = recipient_segment(segment, 0);
        // recipient_segment(0) always resolves the first segment.
        let piece = segment[start..end].trim();
        if let Some((name, email)) = parse_address_piece(piece) {
            output.push((name, email));
        }
        if end >= segment.len() {
            break;
        }
        position += end + 1;
    }
    output
}

fn parse_address_piece(piece: &str) -> Option<(String, String)> {
    let (name, email) = if let Some(open) = piece.rfind('<') {
        if !piece.ends_with('>') {
            return None;
        }
        (
            piece[..open].trim().trim_matches('"').replace("\\\"", "\""),
            piece[open + 1..piece.len() - 1].trim(),
        )
    } else {
        (String::new(), piece.trim())
    };
    if email.parse::<lettre::Address>().is_ok() {
        Some((name, email.to_owned()))
    } else {
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct ContactsModal {
    pub query: String,
    /// Cached filtered/sorted contact indices; recomputed only on edits/search.
    pub matches: Vec<usize>,
    pub searching: bool,
    pub selected: usize,
    pub scroll: usize,
    pub view_height: usize,
    pub pending_count: Option<usize>,
    pub pending_g: bool,
    pub smooth_target: Option<usize>,
    /// Visual-mode anchor in the currently filtered/sorted list. Both v and V
    /// select complete contact rows: there is no characterwise list selection.
    pub visual_anchor: Option<usize>,
    pub visual_linewise: bool,
    /// Stable email identities, not row indices (favorites/search re-sort rows).
    pub marked: HashSet<String>,
    pub edit: Option<ContactEdit>,
    pub confirm_delete: bool,
    pub delete_review: crate::app::ReviewScroll,
    pub help: bool,
    pub help_query: String,
    pub help_selected: usize,
    pub help_scroll: usize,
}

impl ContactsModal {
    #[must_use]
    pub fn visual_range(&self) -> Option<(usize, usize)> {
        self.visual_anchor
            .filter(|_| !self.matches.is_empty())
            .map(|anchor| (anchor.min(self.selected), anchor.max(self.selected)))
    }

    #[must_use]
    pub fn in_visual_range(&self, row: usize) -> bool {
        self.visual_range()
            .is_some_and(|(start, end)| (start..=end).contains(&row))
    }

    pub fn toggle_mark(&mut self, book: &ContactBook) {
        if let Some(&id) = self.matches.get(self.selected)
            && let Some(contact) = book.entries.get(id)
        {
            let identity = contact.email.to_ascii_lowercase();
            if !self.marked.remove(&identity) {
                self.marked.insert(identity);
            }
            // Yazi-style marking: space also advances the cursor.
            self.navigate(self.matches.len(), 1);
        }
    }

    /// In visual mode, Space converts the whole range into persistent marks.
    /// If every entry was already marked it clears them instead.
    pub fn mark_visual_range(&mut self, book: &ContactBook) {
        let Some((start, end)) = self.visual_range() else {
            return;
        };
        let addresses: Vec<String> = self.matches[start..=end]
            .iter()
            .filter_map(|&id| book.entries.get(id))
            .map(|contact| contact.email.to_ascii_lowercase())
            .collect();
        crate::app::vim::toggle_group(&mut self.marked, &addresses);
        self.visual_anchor = None;
    }

    /// A visual range plus independently marked rows form the action set.
    /// Marks intentionally persist through search/filter changes, so users
    /// can gather recipients in multiple searches. The UI displays their count.
    #[must_use]
    pub fn action_ids(&self, book: &ContactBook) -> Vec<usize> {
        // Convert stable email marks to current book IDs only at action time:
        // contact reorderings and search changes cannot change the recipients.
        let marked = book
            .entries
            .iter()
            .enumerate()
            .filter(|(_, contact)| self.marked.contains(&contact.email.to_ascii_lowercase()))
            .map(|(index, _)| index)
            .collect::<HashSet<_>>();
        let all = (0..book.entries.len()).collect::<Vec<_>>();
        crate::app::vim::selected(
            &self.matches,
            &all,
            self.selected,
            self.visual_anchor,
            &marked,
        )
    }

    pub fn clear_selection(&mut self) {
        self.visual_anchor = None;
        self.marked.clear();
    }

    pub fn navigate(&mut self, length: usize, delta: isize) {
        self.smooth_target = None;
        self.selected = crate::app::navigation::bounded_index(self.selected, length, delta);
        self.ensure_visible(length);
    }
    pub fn ensure_visible(&mut self, length: usize) {
        self.selected = self.selected.min(length.saturating_sub(1));
        let height = self.view_height.max(1);
        self.scroll = crate::app::navigation::reveal_row(self.scroll, self.selected, height, length.saturating_sub(height), 0);
    }
    pub fn smooth(&mut self, length: usize, offset: isize) {
        let base = self.smooth_target.unwrap_or(self.selected);
        let target = crate::app::navigation::bounded_index(base, length, offset);
        self.smooth_target = (target != self.selected).then_some(target);
    }
    pub fn advance(&mut self, length: usize) {
        let (next, moved) =
            crate::app::navigation::smooth_step(self.selected, &mut self.smooth_target, length);
        if moved {
            self.selected = next;
            let height = self.view_height.max(1);
            self.scroll = crate::app::navigation::reveal_row(self.scroll, self.selected, height, length.saturating_sub(height), 3);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ContactEdit {
    pub original_email: Option<String>,
    pub name: String,
    pub email: String,
    pub active_email: bool,
    pub cursor: usize,
    pub mode: crate::app::ComposeMode,
    pub visual_anchor: Option<usize>,
    pub(crate) vim_sequence: crate::app::vim::VimSequence,
    history: crate::app::vim::VimHistory<(String, String, bool, usize)>,
}

impl ContactEdit {
    pub fn new(contact: Option<&Contact>) -> Self {
        let name = contact.map_or_else(String::new, |c| c.name.clone());
        let email = contact.map_or_else(String::new, |c| c.email.clone());
        let cursor = name.chars().count();
        Self {
            original_email: contact.map(|c| c.email.clone()),
            name,
            email,
            active_email: false,
            cursor,
            mode: crate::app::ComposeMode::Insert,
            visual_anchor: None,
            vim_sequence: crate::app::vim::VimSequence::default(),
            history: crate::app::vim::VimHistory::new(100),
        }
    }
    pub fn value(&self) -> &str {
        if self.active_email {
            &self.email
        } else {
            &self.name
        }
    }
    fn value_mut(&mut self) -> &mut String {
        if self.active_email {
            &mut self.email
        } else {
            &mut self.name
        }
    }
    pub fn toggle(&mut self) {
        self.active_email = !self.active_email;
        self.cursor = self.value().chars().count();
        self.visual_anchor = None;
        self.vim_sequence.clear();
    }
    fn snapshot(&self) -> (String, String, bool, usize) {
        (
            self.name.clone(),
            self.email.clone(),
            self.active_email,
            self.cursor,
        )
    }
    fn restore(&mut self, snapshot: (String, String, bool, usize)) {
        (self.name, self.email, self.active_email, self.cursor) = snapshot;
        self.visual_anchor = None;
        self.mode = crate::app::ComposeMode::Normal;
    }
    fn record_edit(&mut self) {
        let snapshot = self.snapshot();
        self.history.record(snapshot);
    }
    pub fn undo(&mut self) {
        let current = self.snapshot();
        if let Some(previous) = self.history.undo(current) {
            self.restore(previous);
        }
    }
    pub fn redo(&mut self) {
        let current = self.snapshot();
        if let Some(next) = self.history.redo(current) {
            self.restore(next);
        }
    }
    pub fn delete_range(&mut self, start: usize, end: usize) {
        let end = end.min(self.value().chars().count());
        let start = start.min(end);
        if start == end {
            return;
        }
        self.record_edit();
        let a = char_to_byte(self.value(), start);
        let b = char_to_byte(self.value(), end);
        self.value_mut().replace_range(a..b, "");
        self.cursor = start;
        self.visual_anchor = None;
    }
    pub fn clear_line(&mut self) {
        self.delete_range(0, self.value().chars().count());
        self.mode = crate::app::ComposeMode::Insert;
    }
    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let anchor = self.visual_anchor?;
        if self.mode != crate::app::ComposeMode::Visual {
            return None;
        }
        if self.vim_sequence.has_operator() {
            return None;
        }
        crate::app::vim::visual_chars(anchor, self.cursor, self.value().chars().count())
    }
    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selected_range()?;
        Some(self.value().chars().skip(start).take(end - start).collect())
    }
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.record_edit();
        let offset = char_to_byte(self.value(), self.cursor);
        self.value_mut().insert_str(offset, text);
        self.cursor += text.chars().count();
        self.visual_anchor = None;
    }
    pub fn insert(&mut self, ch: char) {
        if !ch.is_control() {
            self.insert_text(&ch.to_string());
        }
    }
    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.delete_range(self.cursor - 1, self.cursor);
        }
    }
    pub fn move_word(&mut self, forward: bool) {
        self.cursor = crate::app::vim::word_start(self.value(), self.cursor, !forward, true);
    }
}

#[cfg(test)]
mod tests;


#[cfg(test)]
mod viewport_tests {
    use super::*;

    #[test]
    fn smooth_contacts_keep_three_rows_of_context() {
        let mut modal = ContactsModal { view_height: 12, ..Default::default() };
        modal.smooth(100, 25);
        while modal.smooth_target.is_some() { modal.advance(100); }
        assert_eq!(modal.selected - modal.scroll, 8);
        modal.smooth(100, -12);
        while modal.smooth_target.is_some() { modal.advance(100); }
        assert_eq!(modal.selected - modal.scroll, 3);
    }
}
