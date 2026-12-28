use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Size;
use ratatui::widgets::BorderType;
use ratatui_image::{Resize, picker::Picker, protocol::Protocol};

use self::reader_text::{reader_scroll_for_visual_cursor, url_at_cursor};
use self::send_preview::SendPreview;
pub(crate) use self::send_preview::SendPreviewMode;
use crate::app::navigation::{bounded_index, reveal_row, wrapped_index as offset_index};
use crate::app::vim::{
    ReaderNavigation, YankRegister, inner_text_object_range, reader_selection_text,
};
pub use crate::app::vim::{ReaderPosition, ReaderSelection};
#[cfg(test)]
use crate::app::vim::{ReaderWordMotion, reader_word_target};

use crate::app::{
    ATTACHMENT_HELP_ENTRIES, CONTACT_HELP_ENTRIES, CONTACT_EDITOR_HELP, Command, DESTINATION_HELP_ENTRIES, Focus,
    HELP_ENTRIES, command_for_key, ranked_help_matches,
};
use crate::backend::MailboxSyncHint;
use crate::cache::{self, CachedMailbox};
use crate::config::{Config, UiBorderStyle, VisualSelectionStyle};
use crate::contacts::{
    ContactBook, ContactEdit, ContactsModal, recipient_query, recipients, replace_recipient,
    replace_recipients,
};
use crate::mail_image::{MailImageEvent, MailImageLoader};
use crate::model::{
    CacheIdentity, Capabilities, HtmlLine, Mailbox, MailboxRole, MessageBody, MessageFlags,
    MessageId, MessageSummary, OutgoingAttachment, OutgoingMessage,
};
use crate::outgoing::{
    FORWARD_SEPARATOR, ReplyAudience, forward_attribution, forward_html, forward_subject,
    inline_forward_parts, reply_recipients, reply_subject,
};
use crate::setup::{SetupWizard, WizardAction};
use crate::theme::{Theme, load_themes, theme_index};
use crate::worker::{ActionKind, RuntimeEvent, WorkerEvent, WorkerEventKind, WorkerHandle};

// Large feature handlers live alongside the state model. Keeping the types
// here preserves the public API and serialized draft representation.
// Account and application methods are grouped by responsibility. State fields
// and the serialized representation remain defined in this parent module.
mod account_state;
mod mailbox_edit;
pub(crate) use mailbox_edit::{MailboxEditor, MailboxEditorKind};
mod global_search;
mod scheduled;
mod schedule_dialog;
pub(crate) use schedule_dialog::{ScheduleDialog, ScheduleStage};
use scheduled::ScheduledView;
pub(crate) use scheduled::SCHEDULED_HELP;
use global_search::GlobalView;
mod app_animation;
mod app_controls;
mod app_core;
mod app_navigation;
mod app_notices;
mod toasts;
pub(crate) use toasts::ToastEntry;
mod app_reader;
mod app_recovery;
mod app_setup;
// Shared helpers are separate from state ownership and event handling.
mod attachment_util;
mod clipboard_util;
mod compose_util;
mod view_util;
pub(crate) use self::attachment_util::attachment_safe_name;
use self::attachment_util::*;
use self::clipboard_util::*;
use self::compose_util::*;
use self::view_util::*;
mod account_cache;
mod account_sync;
use self::account_sync::{InboxNotifications, MailboxStatusQueue, StatusReason};
pub(crate) use self::manual_review::{ReviewItem, ReviewOperation};
use self::notice_ack::{NoticeAcknowledgments, key_digest};
pub(crate) use self::notices::{NoticeBrowser, NoticeRow};
mod attachment_actions;
mod background_actions;
mod compose_actions;
mod composer;
mod contacts;
mod crypto_actions;
mod file_picker;
mod flag_colors;
mod initialization;
mod input_dispatch;
mod mail_actions;
mod mail_undo;
mod manual_review;
mod mouse;
mod mouse_text;
mod patches;
pub(crate) use patches::{PatchDialog, Stage};
mod notice_ack;
mod notices;
mod reader_actions;
pub(crate) mod reader_text;
mod search_help_actions;
mod send_preview;
mod worker_events;

// Only a foreground network operation can hold the sync footer. If its
// worker never responds, abandon read-only progress instead of spinning forever.
const FOREGROUND_SYNC_TIMEOUT: Duration = Duration::from_secs(120);
// A blocked read-only IMAP request should never make a healthy network wait
// for the socket's 90-second timeout before a fresh connection can start.
const FOREGROUND_RECOVERY_TIMEOUT: Duration = Duration::from_secs(15);
// A large header FETCH may be legitimately slower than LIST/CONNECT.
const FOREGROUND_PAGE_RECOVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Conservative width for authored replies to Linux kernel mailing lists.
pub(crate) const REPLY_WRAP_COLUMNS: usize = 72;

const SMOOTH_SCROLL_ROWS: isize = 22;
const SMOOTH_MAILBOX_ROWS: isize = SMOOTH_SCROLL_ROWS;
const MAX_COUNT_PREFIX: usize = 99_999;
const MESSAGE_SCROLL_OFF: usize = 3;
const READER_SCROLL_OFF: usize = 3;
const PAGE_PREFETCH_MIN: usize = 48;
// Ordinary navigation needs a small working set. Ctrl-j/k temporarily expands
// the window around its destination instead of eagerly fetching 42 bodies for
// every selected row. PEEK never changes the read state.
const BODY_PREFETCH_FORWARD: usize = 12;
const BODY_PREFETCH_BACKWARD: usize = 6;
const BODY_PREFETCH_FAST_FORWARD: usize = 22;
const BODY_PREFETCH_FAST_BACKWARD: usize = 8;
const PREFETCH_WINDOW_REARM_ROWS: usize = 12;
const MAX_WARM_MAILBOXES: usize = 16;
const MAX_CACHED_PREVIEW_BODIES: usize = 80;
const MAX_CACHED_PREVIEW_BYTES: usize = 48 * 1024 * 1024;
// Avoid silently downloading giant attachments simply because the cursor is
// near a message. The user can still fetch any large message explicitly.
const MAX_PREFETCH_MESSAGE_BYTES: u64 = 1024 * 1024;
const MAX_PREFETCH_WINDOW_RAW_BYTES: u64 = 8 * 1024 * 1024;

fn preview_body_bytes(body: &MessageBody) -> usize {
    let text = [
        body.plain_text.as_ref(),
        body.plain_fallback.as_ref(),
        body.html_source.as_ref(),
        body.html_text.as_ref(),
    ]
    .into_iter()
    .flatten()
    .map(|text| text.len())
    .sum::<usize>();
    let rich = body.html_lines.as_ref().map_or(0, |lines| {
        lines
            .iter()
            .flat_map(|line| &line.spans)
            .map(|span| {
                span.text.len()
                    + span.style.link.as_ref().map_or(0, String::len)
                    + span.style.image.as_ref().map_or(0, String::len)
            })
            .sum::<usize>()
    });
    text.saturating_add(rich)
}

fn preview_neighbor_positions(
    position: usize,
    count: usize,
    direction: isize,
    fast: bool,
) -> Vec<usize> {
    if position >= count {
        return Vec::new();
    }
    let (forward, backward) = if fast {
        (BODY_PREFETCH_FAST_FORWARD, BODY_PREFETCH_FAST_BACKWARD)
    } else {
        (BODY_PREFETCH_FORWARD, BODY_PREFETCH_BACKWARD)
    };
    let (ahead, behind) = if direction < 0 {
        (backward, forward)
    } else {
        (forward, backward)
    };
    let after = (1..=ahead)
        .filter_map(|distance| position.checked_add(distance))
        .filter(|index| *index < count);
    let before = (1..=behind).filter_map(|distance| position.checked_sub(distance));
    if direction < 0 {
        before.chain(after).collect()
    } else {
        after.chain(before).collect()
    }
}

/// Put imminent rows first, but also schedule the destination early enough
/// that a long neoscroll has a chance to arrive on a warm body. Never preload
/// unrelated rows between a far-away destination and the current viewport.
fn preview_travel_positions(position: usize, destination: usize, count: usize) -> Vec<usize> {
    if position >= count || destination >= count {
        return Vec::new();
    }
    let direction = if destination < position { -1 } else { 1 };
    let mut positions = vec![position];
    for distance in 1..=3 {
        let next = if direction < 0 {
            position.checked_sub(distance)
        } else {
            position.checked_add(distance).filter(|p| *p < count)
        };
        if let Some(next) = next {
            positions.push(next);
        }
    }
    positions.push(destination);
    let distance = position.abs_diff(destination);
    if distance > 4 {
        // Also warm the row just before arrival, and the next row if the
        // animation continues after another Ctrl-j/k press.
        let before = if direction < 0 {
            destination.checked_add(1)
        } else {
            destination.checked_sub(1)
        };
        let after = if direction < 0 {
            destination.checked_sub(1)
        } else {
            destination.checked_add(1)
        };
        positions.extend(before.into_iter().chain(after).filter(|p| *p < count));
    }
    positions.extend(preview_neighbor_positions(
        destination,
        count,
        direction,
        true,
    ));
    let mut seen = HashSet::new();
    positions.into_iter().filter(|p| seen.insert(*p)).collect()
}

/// Count-only fallback for backends without a reliable identity checkpoint.
/// An equal count with concurrent arrival/deletion cannot be detected here.
fn inbox_new_mail_count(from_poll: bool, known: bool, previous: usize, now: usize) -> usize {
    if from_poll && known {
        now.saturating_sub(previous)
    } else {
        0
    }
}

#[derive(Debug, Clone)]
pub struct StatusLine {
    pub text: String,
    pub is_error: bool,
    expires_at: Option<Instant>,
    revision: u64,
    toast: bool,
}

impl StatusLine {
    fn next_revision() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Persistent context (progress, search or idle state), not an alert.
    pub(crate) fn context(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            expires_at: None,
            revision: Self::next_revision(),
            toast: false,
        }
    }

    pub(crate) fn is_toast(&self) -> bool {
        self.toast
    }

    /// Routine feedback belongs in the footer, not the notification history.
    pub(crate) fn info(text: impl Into<String>) -> Self {
        Self::context(text)
    }

    /// Explicitly announce a meaningful result, rather than routine feedback.
    pub(crate) fn notify(text: impl Into<String>) -> Self {
        Self {
            toast: true,
            ..Self::context(text)
        }
    }

    pub(crate) fn notify_for(text: impl Into<String>, duration: Duration) -> Self {
        Self {
            toast: true,
            ..Self::temporary(text, duration)
        }
    }

    pub(crate) fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            expires_at: None,
            revision: Self::next_revision(),
            toast: true,
        }
    }

    /// Short-lived footer feedback, without creating a toast.
    pub fn temporary(text: impl Into<String>, duration: Duration) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            expires_at: Some(Instant::now() + duration),
            revision: Self::next_revision(),
            toast: false,
        }
    }

    pub(crate) fn temporary_error(text: impl Into<String>, duration: Duration) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            expires_at: Some(Instant::now() + duration),
            revision: Self::next_revision(),
            toast: true,
        }
    }

    #[must_use]
    pub fn expired(&self) -> bool {
        self.expires_at
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ComposeField {
    To,
    Cc,
    Bcc,
    Subject,
    Headers,
    Body,
}

impl ComposeField {
    const fn next(self) -> Self {
        match self {
            Self::To => Self::Cc,
            Self::Cc => Self::Bcc,
            Self::Bcc => Self::Subject,
            Self::Subject | Self::Headers => Self::Body,
            Self::Body => Self::To,
        }
    }

    const fn previous(self) -> Self {
        match self {
            Self::To => Self::Body,
            Self::Cc => Self::To,
            Self::Bcc => Self::Cc,
            Self::Subject => Self::Bcc,
            Self::Headers | Self::Body => Self::Subject,
        }
    }
}

/// A displayed Compose body row. Soft wraps share the same logical line;
/// source offsets always refer to characters in the *unmodified* draft.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ComposeBodyRow {
    pub start: usize,
    pub end: usize,
    pub line_start: usize,
    pub logical_line: usize,
    pub continuation: bool,
}

/// Display a literal tab as four spaces without changing the draft bytes.
pub(crate) const COMPOSE_TAB_SPACES: &str = "    ";

fn compose_grapheme_width(grapheme: &str) -> usize {
    if grapheme == "\t" {
        COMPOSE_TAB_SPACES.len()
    } else {
        unicode_width::UnicodeWidthStr::width(grapheme)
    }
}

/// Use the same column width for rendering and Vim motions. The four cells
/// reserved for line numbers are excluded by the caller.
pub(crate) fn compose_body_rows(body: &str, width: usize) -> Vec<ComposeBodyRow> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    let mut line_start = 0;
    let mut logical_line = 0;
    let mut cells = 0usize;
    let mut continuation = false;
    let mut position = 0;
    let mut break_at = None;
    let mut previous_space = false;
    for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(body, true) {
        if grapheme.ends_with('\n') {
            let trailing = grapheme.chars().count().saturating_sub(1);
            rows.push(ComposeBodyRow {
                start,
                end: position + trailing,
                line_start,
                logical_line,
                continuation,
            });
            position += grapheme.chars().count();
            start = position;
            line_start = position;
            logical_line += 1;
            cells = 0;
            continuation = false;
            break_at = None;
            previous_space = false;
            continue;
        }
        let whitespace = grapheme.chars().all(char::is_whitespace);
        if previous_space && !whitespace && position > start {
            break_at = Some((position, cells));
        }
        let char_width = compose_grapheme_width(grapheme).min(width);
        if cells > 0 && cells + char_width > width {
            // Prefer moving the entire word to the next visual row. Only a
            // token wider than the viewport itself needs a hard visual split.
            let (end, used) = if whitespace {
                break_at = None;
                (position, cells)
            } else {
                break_at.take().unwrap_or((position, cells))
            };
            rows.push(ComposeBodyRow {
                start,
                end,
                line_start,
                logical_line,
                continuation,
            });
            start = end;
            cells = cells.saturating_sub(used);
            continuation = true;
        }
        cells += char_width;
        position += grapheme.chars().count();
        previous_space = whitespace;
    }
    rows.push(ComposeBodyRow {
        start,
        end: position,
        line_start,
        logical_line,
        continuation,
    });
    rows
}

fn compose_body_cursor_row(rows: &[ComposeBodyRow], cursor: usize) -> usize {
    // At a soft-wrap boundary the cursor belongs to the next visual row.
    rows.iter()
        .rposition(|row| row.start <= cursor)
        .unwrap_or(0)
}

fn compose_body_column(body: &str, start: usize, cursor: usize) -> usize {
    let text = body
        .chars()
        .skip(start)
        .take(cursor.saturating_sub(start))
        .collect::<String>();
    unicode_segmentation::UnicodeSegmentation::graphemes(text.as_str(), true)
        .map(compose_grapheme_width)
        .sum()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ComposeMode {
    Normal,
    Insert,
    Visual,
}

impl ComposeMode {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "INSERT",
            Self::Visual => "VISUAL",
        }
    }
}

/// A local directory picker. The state is intentionally not stored in drafts;
/// only files the user actually selected are persisted.
#[derive(Debug, Clone)]
pub struct ComposeFileEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_directory: bool,
}

#[derive(Debug, Clone)]
pub struct ComposeFilePicker {
    pub directory: PathBuf,
    pub entries: Vec<ComposeFileEntry>,
    pub selected: usize,
    pub show_hidden: bool,
    /// Save-to-directory mode: never read or decode file contents.
    pub directory_only: bool,
    /// Adjacent panes are cached on movement, never loaded by the renderer.
    pub parent_entries: Vec<ComposeFileEntry>,
    pub parent_selected: usize,
    pub preview: ComposeFilePreview,
    pub pending_count: usize,
    pub pending_g: bool,
    /// One-step-per-frame Ctrl-j/k motion, using the existing animation clock.
    pub smooth_target: Option<usize>,
    /// Inclusive visual selection anchored at the line where v was pressed.
    pub visual_anchor: Option<usize>,
    pub help_visible: bool,
    pub help_query: String,
    pub help_selected: usize,
    pub help_scroll: usize,
    /// Incremental search of the current directory (Enter accepts highlighted row).
    pub search_query: Option<String>,
    /// Pending PDF conversion is debounced so scrolling past PDFs starts no process.
    pdf_preview_due: Option<(PathBuf, Instant)>,
    /// No more than two PDF converters may run simultaneously.
    pdf_preview_inflight: HashSet<PathBuf>,
    /// Worker threads only put completed conversions here; never touch UI state.
    pdf_preview_results: Arc<Mutex<VecDeque<PdfPreviewResult>>>,
    /// Small in-memory cache prevents repeated PDF conversion on cursor reversals.
    pdf_preview_cache: VecDeque<(PathBuf, Result<Vec<u8>, String>)>,
}

const PDF_PREVIEW_DEBOUNCE: Duration = Duration::from_millis(140);
const PDF_PREVIEW_CONCURRENCY: usize = 2;
const PDF_PREVIEW_CACHE_SIZE: usize = 6;

#[derive(Debug, Clone)]
pub enum ComposeFilePreview {
    Empty,
    Directory(Vec<ComposeFileEntry>),
    Loading(&'static str),
    Text { lines: Vec<String>, truncated: bool },
    Patch(crate::patch_preview::PatchPreview),
    Binary(u64),
    Image(Vec<u8>),
    Error(String),
}

fn compose_read_dir(directory: &Path, show_hidden: bool) -> anyhow::Result<Vec<ComposeFileEntry>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(directory)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = item.path();
        let is_directory = path.is_dir();
        if is_directory || path.is_file() {
            entries.push(ComposeFileEntry {
                path,
                name,
                is_directory,
            });
        }
    }
    entries.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

/// Render a small first-page JPEG via Poppler in a *background worker*.
/// JPEG thumbnails are much cheaper to encode/decode than full-resolution PNGs.
/// The TUI thread must never call this function (or wait on its child process).
fn compose_pdf_thumbnail(path: &Path) -> anyhow::Result<Vec<u8>> {
    let temp = tempfile::tempdir()?;
    let output = temp.path().join("preview");
    let mut child = ProcessCommand::new("pdftoppm")
        .args([
            "-f",
            "1",
            "-l",
            "1",
            "-singlefile",
            "-scale-to",
            "850",
            "-jpeg",
            "-jpegopt",
            "quality=70",
        ])
        .arg(path)
        .arg(&output)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| anyhow::anyhow!("PDF preview requires Poppler's pdftoppm: {error}"))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                anyhow::bail!("PDF preview could not render page one");
            }
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("PDF preview timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let rendered = output.with_extension("jpg");
    let metadata = std::fs::metadata(&rendered)?;
    if metadata.len() > 16 * 1024 * 1024 {
        anyhow::bail!("PDF thumbnail too large");
    }
    Ok(std::fs::read(rendered)?)
}

fn compose_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["png", "jpg", "jpeg", "gif", "webp"]
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

fn validate_picker_attachment(path: &Path) -> anyhow::Result<()> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > 16 * 1024 * 1024 {
        anyhow::bail!(
            "attachment must be a file of at most 16 MiB: {}",
            path.display()
        );
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct RemovedAttachment {
    index: usize,
    path: PathBuf,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DraftSource {
    pub mailbox: String,
    pub id: MessageId,
}

/// Original HTML and its exact editable plain quotation. This is preview-only;
/// it must never become an outgoing MIME alternative or forwarded attachment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ReplyHtmlQuote {
    source: Arc<str>,
    quoted_body: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Composer {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    /// File-picker selections (supports spaces and semicolons in filenames).
    pub attachment_paths: Vec<PathBuf>,
    pub headers: String,
    #[serde(skip)]
    pub file_picker: Option<ComposeFilePicker>,
    #[serde(skip)]
    pub attachment_manager_open: bool,
    #[serde(skip)]
    pub attachment_manager_selected: usize,
    #[serde(skip)]
    pub attachment_manager_visual_anchor: Option<usize>,
    #[serde(skip)]
    pub attachment_manager_marked: HashSet<usize>,
    /// Undo stack for detach operations in Ctrl+D; deliberately independent of text undo.
    #[serde(skip)]
    removed_attachments: Vec<RemovedAttachment>,
    #[serde(skip)]
    pub advanced_headers_open: bool,
    #[serde(skip)]
    advanced_previous: Option<(ComposeField, ComposeMode, usize)>,
    pub subject: String,
    pub body: String,
    /// Hard-wrap newly written reply prose, leaving quoted source lines untouched.
    pub reply_wrap: bool,
    /// Replies, forwards and drafts originating from encrypted mail may never
    /// be sent or uploaded unencrypted, even after restarting or changing config.
    pub require_openpgp: bool,
    pub field: ComposeField,
    pub mode: ComposeMode,
    pub cursor: usize,
    pub visual_anchor: Option<usize>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Original RFC 5322 message retained to reconstruct HTML/attachments
    /// for inline forwarding, including postponed drafts. Never serialized as
    /// a .eml attachment in the default forwarding workflow.
    pub forwarded_raw: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_html_quote: Option<ReplyHtmlQuote>,
    /// True until the original MIME/recipients are prepared. Prevents silently
    /// sending a partial reply/forward while the source is still loading.
    pub original_loading: bool,
    /// A local recovery draft retains enough information to retry its source.
    #[serde(default)]
    original_source: Option<ComposeSource>,
    /// Original server draft, used to preserve attached MIME parts on resubmit.
    #[serde(default)]
    pub draft_raw: Option<Vec<u8>>,
    /// Names of attachments already embedded in a server draft. Read-only in
    /// the attachment manager; retained when editing the text or re-saving.
    pub draft_attachment_names: Vec<String>,
    /// Only retire an earlier server draft AFTER SMTP accepts or a replacement
    /// draft is successfully appended. Keep in local recovery JSON as well.
    #[serde(default)]
    pub draft_source: Option<DraftSource>,
    pub sending: bool,
    pub confirm_send: bool,
    /// Prompt before discarding a nonempty unsent message. Not stored in drafts.
    #[serde(skip)]
    pub exit_prompt: bool,
    /// Transient outgoing review; never persisted with drafts.
    #[serde(skip)]
    pub(crate) send_preview: SendPreview,
    #[serde(skip)]
    pub help_visible: bool,
    #[serde(skip)]
    pub contact_suggestion: usize,
    #[serde(skip)]
    pub dismissed_contact_query: Option<String>,
    #[serde(skip)]
    pub help_query: String,
    #[serde(skip)]
    pub help_selected: usize,
    #[serde(skip)]
    pub help_scroll: usize,
    /// Ephemeral viewport state shared by Compose body rendering and motions.
    #[serde(skip)]
    pub body_view_width: usize,
    #[serde(skip)]
    pub body_scroll: usize,
    #[serde(skip)]
    pub(crate) body_saved_cursor: Option<usize>,
    #[serde(skip)]
    pub body_smooth_target: Option<usize>,
    #[serde(skip)]
    body_preferred_column: Option<usize>,
    #[serde(skip)]
    pub visual_linewise: bool,
    /// Transient Vim operator/count state; never serialized into drafts.
    #[serde(skip)]
    vim_sequence: crate::app::vim::VimSequence,
    /// Bounded undo/redo of one field's value/cursor at a time.
    #[serde(skip)]
    edit_history: crate::app::vim::VimHistory<(ComposeField, String, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ComposeIntent {
    Reply {
        quote: bool,
        audience: ReplyAudience,
    },
    Forward,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ComposeSource {
    mailbox: String,
    summary: MessageSummary,
    cache_identity: Option<CacheIdentity>,
    intent: ComposeIntent,
    /// Baseline text at initial editor opening. Persist this across a locally
    /// postponed draft so a late MIME response can never overwrite user prose.
    #[serde(default)]
    initial_body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingCompose {
    account: usize,
    /// Zero means the editor is open while a verified server identity is pending.
    request_id: u64,
    message_id: MessageId,
    intent: ComposeIntent,
    mailbox: String,
    summary: MessageSummary,
    /// The immutable generation of the message selected from disk.
    cache_identity: Option<CacheIdentity>,
    /// A cache-only request must never access the network with an unverified UID.
    cache_only: bool,
    /// Snapshot of the initial editor text; late MIME must not overwrite edits.
    initial_body: String,
}

/// Ownership of a confirmed outgoing draft is independent of the active
/// account and editor. Keep it until submission succeeds, is safely queued,
/// or the user explicitly restores it (including after an ambiguous failure).
struct DetachedSend {
    autocrypt: Option<crate::openpgp::autocrypt::Plan>,
    account: usize,
    composer: Composer,
    resumed_local_draft: bool,
}

/// A pending read-only Drafts preview. Enter opens the normal reader first;
/// the Yes/No dialog is shown only once the original MIME is ready.
struct PendingDraft {
    account: usize,
    request_id: u64,
    mailbox: String,
    message_id: MessageId,
    composer: Option<Composer>,
}

/// Match a query as an ordered, case-insensitive subsequence. Consecutive
/// characters, word boundaries and exact substrings rank ahead of scattered
/// matches; no external search dependency or indexing is required for a page.
fn mail_fuzzy_score(field: &str, query_lower: &str) -> Option<i64> {
    let lower = field.to_lowercase();
    if query_lower.is_empty() {
        return Some(0);
    }
    let mut wanted = query_lower.chars();
    let mut next = wanted.next();
    let mut previous_match = None;
    let mut previous_char: Option<char> = None;
    let mut score = 0i64;
    let mut length = 0usize;
    for (position, ch) in lower.chars().enumerate() {
        length += 1;
        if next == Some(ch) {
            score += 10;
            if previous_char.is_none_or(|c| !c.is_alphanumeric()) {
                score += 9;
            }
            if let Some(prev) = previous_match {
                if position == prev + 1 {
                    score += 12;
                } else {
                    score -= i64::try_from(position - prev - 1).unwrap_or(100).min(12);
                }
            }
            previous_match = Some(position);
            next = wanted.next();
        }
        previous_char = Some(ch);
    }
    if next.is_some() {
        return None;
    }
    if lower.contains(query_lower) {
        score += 80;
    }
    score -= i64::try_from(length / 20).unwrap_or(10).min(10);
    Some(score)
}

/// Cache only row indices and weak header identities, never a duplicate copy
/// of message strings. A changed header, order, query or matching mode rebuilds it.
#[derive(Default)]
struct LocalSearchIndex {
    query: String,
    mode: crate::config::MailSearchMode,
    headers: Vec<std::sync::Weak<crate::model::MessageHeaders>>,
    rows: Arc<Vec<usize>>,
}

impl LocalSearchIndex {
    fn matches(
        &mut self,
        messages: &[MessageSummary],
        query: &str,
        mode: crate::config::MailSearchMode,
    ) -> Arc<Vec<usize>> {
        if self.query == query
            && self.mode == mode
            && self.headers.len() == messages.len()
            && self
                .headers
                .iter()
                .zip(messages)
                .all(|(old, message)| old.as_ptr() == Arc::as_ptr(&message.headers))
        {
            return Arc::clone(&self.rows);
        }
        self.query = query.to_owned();
        self.mode = mode;
        self.headers = messages
            .iter()
            .map(|m| Arc::downgrade(&m.headers))
            .collect();
        let mut matches: Vec<_> = messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                let fields = [
                    message.subject.as_str(),
                    message.from_name.as_str(),
                    message.from_address.as_str(),
                    message.date_label.as_ref(),
                    message.to.as_str(),
                    message.cc.as_str(),
                    message.bcc.as_str(),
                ];
                let mut fields = fields
                    .into_iter()
                    .chain(message.attachment_names_hint.iter().map(String::as_str));
                let score = match mode {
                    crate::config::MailSearchMode::Strict => fields
                        .any(|field| field.to_lowercase().contains(query))
                        .then_some(0),
                    crate::config::MailSearchMode::Fuzzy => fields
                        .filter_map(|field| mail_fuzzy_score(field, query))
                        .max(),
                };
                score.map(|score| (index, score))
            })
            .collect();
        if mode == crate::config::MailSearchMode::Fuzzy {
            matches.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        }
        self.rows = Arc::new(matches.into_iter().map(|(index, _)| index).collect());
        Arc::clone(&self.rows)
    }
}

#[derive(Clone)]
struct QueuedSeen {
    identity: Option<CacheIdentity>,
    seen: bool,
}

pub struct AccountState {
    pub(super) send_delay: Duration,
    pub(super) mailbox_placements: Vec<(String, String, bool)>,
    pub name: String,
    pub default_mailbox: String,
    pub exclude_mailboxes: Vec<String>,
    pub from: String,
    signature: Option<String>,
    mailbox_signatures: std::collections::BTreeMap<String, String>,
    pub outgoing_configured: bool,
    pub copy_to: Option<String>,
    pub openpgp: Option<crate::openpgp::OpenPgpConfig>,
    pub capabilities: Option<Capabilities>,
    pub mailboxes: Vec<Mailbox>,
    pub mailbox_index: usize,
    pub mailbox_view_offset: usize,
    pub mailbox_view_height: usize,
    pub current_mailbox: Option<String>,
    pub messages: Vec<MessageSummary>,
    pub message_index: usize,
    pub preview_scroll: u16,
    pub message_view_offset: usize,
    pub message_view_height: usize,
    pub smooth_message_target: Option<usize>,
    pub smooth_mailbox_target: Option<usize>,
    pub smooth_preview_target: Option<u16>,
    pub preview_max_scroll: u16,
    pub prefer_html: bool,
    reader_html_width: Option<usize>,
    pub page_size: usize,
    pub next_page_offset: usize,
    pub has_more: bool,
    pub page_inflight: Option<(String, usize)>,
    page_request_id: Option<u64>,
    body_request_id: Option<u64>,
    last_prefetch_window: Option<(String, Vec<MessageId>)>,
    last_prefetch_anchor: Option<(String, usize, isize)>,
    mailbox_cache: HashMap<String, CachedMailbox>,
    warm_folder_order: VecDeque<String>,
    /// Read-only speculative folder loads; only one outstanding per account.
    mailbox_warm_queue: VecDeque<String>,
    mailbox_warm_request: Option<(u64, String)>,
    cache_writer: Option<cache::Writer>,
    body_store: Option<cache::BodyStore>,
    raw_store: Option<cache::RawStore>,
    cache_identities: HashMap<String, CacheIdentity>,
    uid_nexts: HashMap<String, u32>,
    unverified_mailboxes: HashSet<String>,
    pub search_query: String,
    pub search_editing: bool,
    pub native_view: Option<crate::backend::MailboxView>,
    pub(crate) local_thread_view: Option<crate::threading::LocalThreadView>,
    /// Ordinary mailbox grouping preference, independent of temporary views.
    pub(crate) threading_enabled: bool,
    local_thread_index: std::cell::RefCell<crate::threading::LocalThreadIndex>,
    // Only active-mailbox state. Extras stay after the canonical page window.
    expanded_threads: HashSet<MessageId>,
    inline_thread_extra: HashSet<MessageId>,
    inline_thread_requests: HashMap<u64, MessageId>,
    pub search_mode: crate::config::MailSearchMode,
    local_search_index: std::cell::RefCell<LocalSearchIndex>,
    pub bodies: HashMap<MessageId, MessageBody>,
    pub pending_bodies: HashSet<MessageId>,
    pub pending_seen: HashMap<MessageId, u64>,
    pending_flag_colors: Vec<flag_colors::PendingFlagColor>,
    flag_store: Option<cache::FlagStore>,
    deferred_flags: Vec<cache::FlagIntent>,
    // Non-journaled Seen writes survive navigation for count reconciliation.
    pending_seen_counts: HashMap<u64, (String, MessageId, bool)>,
    queued_seen: HashMap<(String, MessageId), QueuedSeen>,
    // Only dirty folders need a separate server snapshot. The mailbox fields
    // contain the optimistic display counts until the next accepted STATUS.
    count_baselines: HashMap<String, (usize, usize)>,
    // One small record per queued move/delete, used only for local cancellation.
    mutation_count_adjustments: HashMap<(String, MessageId), MutationCountAdjustment>,
    deferred_seen: Vec<cache::DeferredSeen>,
    // Crash-durable destructive operations. NeedsReview entries must never
    // be automatically retried after an ambiguous IMAP response.
    deferred_mutations: Vec<cache::DeferredMutation>,
    inflight_deferred_mutations: HashMap<u64, cache::DeferredMutation>,
    // The server ACK is already known. Retry only the local checkpoint, not
    // the completed operation. A crash still leaves the durable NeedsReview.
    mutation_checkpoint_error: Option<String>,
    // Only offline/restored operations should produce queue notices. The
    // normal online queue -> in-flight transition is NOT an alert.
    offline_notice_mutations: HashSet<String>,
    outbox_store: Option<crate::outgoing::outbox::Store>,
    outbox: Vec<crate::outgoing::outbox::QueuedSend>,
    offline_notice_sends: HashSet<String>,
    // A failure is a notice only after an actual connection problem, never
    // merely because a newly opened account is still connecting.
    offline_incident_active: bool,
    offline_incident_number: u64,
    inflight_outbox: HashMap<u64, String>,
    next_server_schedule_check: Option<Instant>,
    outbox_checkpoint_error: Option<String>,
    // Correlates Seen ACKs with the original mailbox, including navigation.
    inflight_deferred_seen: HashMap<u64, cache::DeferredSeen>,
    status_requests: MailboxStatusQueue,
    inbox_notifications: InboxNotifications,
    pending_inbox_refresh: bool,
    jmap: bool,
    graph: bool,
    last_periodic_poll: Option<Instant>,
    pending_account_refresh: bool,
    push_list_inflight: bool,
    pending_mutation_labels: HashMap<u64, &'static str>,
    mail_undo: VecDeque<mail_undo::MailUndo>,
    waiting_mail_cache: std::cell::RefCell<HashMap<String, mail_undo::WaitingMailProjection>>,
    flat_row_cache: std::cell::RefCell<Arc<Vec<usize>>>,
    mail_redo: VecDeque<mail_undo::MailUndo>,
    undo_key: String,
    pending_undo_refresh: HashMap<u64, (String, String, bool, mail_undo::MailUndo)>,
    pending_destination_refresh: HashMap<u64, String>,
    pub connecting: bool,
    connect_request_id: Option<u64>,
    // A list response/error must close only the matching list request.
    mailbox_list_request_id: Option<u64>,
    // Bounded tombstones for LIST requests abandoned by refresh/disconnect.
    // Their late errors must not tear down a newly connected session.
    abandoned_list_requests: VecDeque<u64>,
    sync_progress_at: Option<Instant>,
    pub mailboxes_loading: bool,
    pub messages_loading: bool,
    pub last_scan_micros: Option<u128>,
    pub restore_message_index: Option<usize>,
    pub worker: WorkerHandle,
    foreground_generation: u64,
}

#[derive(Default)]
struct MutationCountAdjustment {
    source: (usize, usize),
    destination: (usize, usize),
}

// Ignore journal state: Queued -> NeedsReview is a normal in-flight
// transition, so the notice must retain its identity until the server ACK.
fn mutation_notice_key(entry: &cache::DeferredMutation) -> String {
    format!(
        "{}:{}:{:?}:{:?}",
        entry.mailbox, entry.validity, entry.kind, entry.ids
    )
}

fn notice_count(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

// A single displayed notice can represent several queued actions. Track
// acknowledgment per action, not per aggregate count: completing one of three
// already-acknowledged emails must not resurrect the banner for the other two.
struct WarningNotice {
    identities: Vec<String>,
    message: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum MutationKind {
    Delete,
    Move { destination: String },
    Spam { destination: String, junk: bool },
    Archive { destination: String },
}

/// One-row-per-frame smooth cursor movement shared by review dialogs.
#[derive(Debug, Clone, Default)]
pub struct ReviewScroll {
    pub position: usize,
    target: Option<usize>,
}

impl ReviewScroll {
    /// Normalize both the actual position and any queued destination on resize.
    pub fn clamp(&mut self, count: usize) {
        let last = count.saturating_sub(1);
        self.position = self.position.min(last);
        self.target = self
            .target
            .map(|target| target.min(last))
            .filter(|target| *target != self.position);
    }

    pub fn jump(&mut self, position: usize, count: usize) {
        self.position = position.min(count.saturating_sub(1));
        self.target = None;
    }

    pub fn queue(&mut self, count: usize, delta: isize) {
        self.clamp(count);
        let origin = self.target.unwrap_or(self.position);
        let next = origin
            .saturating_add_signed(delta)
            .min(count.saturating_sub(1));
        self.target = (next != self.position).then_some(next);
    }

    pub fn active(&self) -> bool {
        self.target.is_some()
    }

    pub fn advance(&mut self) {
        if let Some(target) = self.target {
            self.position = self
                .position
                .saturating_add_signed(if target > self.position { 1 } else { -1 });
            if self.position == target {
                self.target = None;
            }
        }
    }
}

/// Separate fields so mail review columns stay aligned regardless of subject length.
#[derive(Debug, Clone)]
pub struct MailReviewItem {
    pub subject: String,
    pub from_address: String,
}

#[derive(Debug, Clone)]
pub struct MutationConfirmation {
    pub prompt: String,
    pub items: Vec<MailReviewItem>,
    pub review: ReviewScroll,
    source: String,
    ids: Vec<MessageId>,
    kind: MutationKind,
}

impl MutationConfirmation {
    pub fn is_archive(&self) -> bool {
        matches!(self.kind, MutationKind::Archive { .. })
    }
}

/// An attachment is only detached after the user accepts the review.
#[derive(Debug, Clone)]
pub struct DetachConfirmation {
    pub paths: Vec<PathBuf>,
    pub review: ReviewScroll,
}

type PdfPreviewResult = (PathBuf, Result<Vec<u8>, String>);
type AttachmentCacheEntry = (
    (usize, String, Option<CacheIdentity>, MessageId),
    Arc<Vec<OutgoingAttachment>>,
);
type AttachmentPreviewResult = (usize, Result<image::DynamicImage, String>);

struct ReaderImage {
    source: String,
    protocol: Protocol,
}

fn reader_image_target_size(
    native: (u32, u32),
    html: (Option<u32>, Option<u32>),
    font: (u16, u16),
    max_cells: (u16, u16),
) -> Size {
    let (native_width, native_height) = native;
    let (html_width, html_height) = html;
    let (font_width, font_height) = font;
    let (max_width_cells, max_height_cells) = max_cells;
    let native_width = native_width.max(1);
    let native_height = native_height.max(1);
    let font_width = u32::from(font_width.max(1));
    let font_height = u32::from(font_height.max(1));

    // HTML width/height are CSS pixels, while Picker::font_size() is reported
    // in terminal/device pixels. Email templates commonly ship 2x (Retina)
    // bitmaps and ask browsers to display them at half the backing resolution.
    // Treat the sender's CSS box as up to 2 device pixels per CSS pixel, capped
    // by the decoded bitmap below. This lets a 148x48 logo declared as 74x24
    // occupy its natural 148x48 device-pixel footprint instead of looking about
    // half-size in a HiDPI terminal, without ever inventing pixels for a 1x asset.
    const EMAIL_CSS_DEVICE_SCALE: u32 = 2;
    let scale_css_px = |value: u32| value.max(1).saturating_mul(EMAIL_CSS_DEVICE_SCALE);

    // Keep the decoded source at full resolution and use the scaled HTML box
    // only to choose the terminal-cell area handed to ratatui-image. The bitmap
    // itself is still resized exactly once by the graphics protocol.
    let (desired_width_px, desired_height_px) = match (html_width, html_height) {
        (Some(width), Some(height)) => (scale_css_px(width), scale_css_px(height)),
        (Some(width), None) => {
            let width = scale_css_px(width);
            let height = u32::try_from(
                (u64::from(native_height) * u64::from(width)).div_ceil(u64::from(native_width)),
            )
            .unwrap_or(u32::MAX)
            .max(1);
            (width, height)
        }
        (None, Some(height)) => {
            let height = scale_css_px(height);
            let width = u32::try_from(
                (u64::from(native_width) * u64::from(height)).div_ceil(u64::from(native_height)),
            )
            .unwrap_or(u32::MAX)
            .max(1);
            (width, height)
        }
        (None, None) => (native_width, native_height),
    };

    // Preserve the no-upscale rule. A high-DPI source can use its extra backing
    // pixels, but a true 1x/tiny bitmap is never enlarged beyond native size.
    let desired_width_px = desired_width_px.min(native_width);
    let desired_height_px = desired_height_px.min(native_height);
    let width_cells = u16::try_from(desired_width_px.div_ceil(font_width))
        .unwrap_or(u16::MAX)
        .max(1)
        .min(max_width_cells.max(1));
    let height_cells = u16::try_from(desired_height_px.div_ceil(font_height))
        .unwrap_or(u16::MAX)
        .max(1)
        .min(max_height_cells.max(1));

    Size::new(width_cells, height_cells)
}

#[derive(Debug, Clone)]
pub struct NewMailNotice {
    pub account: String,
    pub count: usize,
    pub sender: String,
    pub subject: String,
    pub excerpt: String,
}

pub struct App {
    pub accounts: Vec<AccountState>,
    pub(crate) schedule_input: Option<ScheduleDialog>,
    pub(crate) military_time: bool,
    pub(crate) mailbox_icons: bool,
    pub(crate) global_view: Option<GlobalView>,
    pub(crate) scheduled_view: Option<ScheduledView>,
    pub(crate) mailbox_edit_input: Option<MailboxEditor>,
    mailbox_edit_request: Option<(usize, u64)>,
    pub(crate) keymap: crate::app::keymap::Keymap,
    pub(crate) keymap_capture: bool,
    pub(crate) patch_dialog: Option<Box<PatchDialog>>,
    pub(crate) flag_picker: Option<flag_colors::FlagPicker>,
    pub(crate) flag_labels: [String; 7],
    pub(crate) flag_icon_style: crate::config::FlagIconStyle,
    pub(crate) flag_palette: crate::config::FlagPalette,
    patch_config: crate::config::PatchesConfig,
    pub account_index: usize,
    pub focus: Focus,
    pub status: StatusLine,
    toasts: toasts::ToastState,
    sync_spinner_frame: usize,
    pub startup_warnings: Vec<String>,
    pub show_startup_warnings: bool,
    // UI acknowledgment only; never alters durable Outbox/mutation state.
    pub acknowledged_warning_keys: HashSet<String>,
    notice_ack_store: Option<NoticeAcknowledgments>,
    notice_first_seen: HashMap<String, u64>,
    pub(crate) notices: NoticeBrowser,
    pub manual_review_visible: bool,
    pub manual_review_selected: usize,
    manual_review_pending: Option<ReviewItem>,
    pub should_quit: bool,
    /// Set only when a supervised CLI process can release its terminal.
    pub(crate) background_quit_allowed: bool,
    /// In-app first-run or add-account setup, modal over normal mail UI.
    pub setup: Option<SetupWizard>,
    pub remove_account_confirmation: Option<String>,
    /// Purge only after reload has dropped the removed account's cache writer.
    pub pending_account_cleanup: Vec<crate::config::AccountConfig>,
    pub setup_config_path: PathBuf,
    pub setup_reload_requested: bool,
    setup_sender: Option<SyncSender<RuntimeEvent>>,
    inbox_poll_interval: Duration,
    new_mail_sound_enabled: bool,
    new_mail_notifications_enabled: bool,
    notification_icon_style: crate::config::NotificationIconStyle,
    new_mail_since_launch: usize,
    new_mail_sound_name: String,
    new_mail_sound_file: Option<String>,
    new_mail_notices: VecDeque<NewMailNotice>,
    pub mailbox_width_percent: u16,
    mailbox_restore_width_percent: u16,
    pub mailbox_resizing: bool,
    pub preview_width_percent: u16,
    pub preview_resizing: bool,
    panel_width_save_due: Option<Instant>,
    dirty_panel_widths: [bool; 2],
    pub sidebar_visible: bool,
    pub preview_split: bool,
    pub message_open: bool,
    pub(crate) reader_navigation: ReaderNavigation,
    pub(crate) reader_mouse_links: crate::ui::ReaderMouseLinks,
    text_mouse_drag: Option<mouse_text::TextMouseDrag>,
    text_mouse_menu: Option<mouse_text::TextMouseMenu>,
    reader_pending_inner_object: bool,
    reader_line_count: usize,
    reader_view_height: usize,
    /// Follow the Vim cursor after the renderer measures wrapped terminal rows.
    /// Mouse/independent preview scrolling should not snap back on idle redraws.
    reader_scroll_follow_pending: bool,
    image_picker: Option<Picker>,
    image_loader: Option<MailImageLoader>,
    image_runtime_tx: Option<SyncSender<RuntimeEvent>>,
    reader_image: Option<ReaderImage>,
    reader_image_pending: Option<String>,
    reader_image_size_hint: Option<(Option<u32>, Option<u32>)>,
    reader_image_target_width: u16,
    reader_image_target_height: u16,
    pub reader_images_enabled: bool,
    /// Show Git patch colors even inside quoted mailing-list replies.
    pub quoted_diff_highlighting: bool,
    pub show_header_details: bool,
    theme_config_path: Option<PathBuf>,
    pub attachment_picker_visible: bool,
    pub attachment_selection: usize,
    pub attachment_files: Arc<Vec<OutgoingAttachment>>,
    /// TempPath deletes the opened attachment on eviction or App shutdown.
    /// Bound both the number and total size of these exports.
    opened_attachment_files: VecDeque<Arc<tempfile::TempPath>>,
    pub remote_attachment_refs: Vec<crate::backend::RemoteAttachment>,
    remote_preview_request: Option<(u64, usize)>,
    remote_preview_file: Option<(usize, Arc<OutgoingAttachment>)>,
    remote_transfer_request: Option<u64>,
    // A small per-session MIME cache makes reopening a received attachment
    // browser instantaneous instead of refetching the entire raw email.
    // Include UIDVALIDITY to avoid reusing a recycled IMAP UID.
    attachment_source: Option<(usize, String, Option<CacheIdentity>, MessageId)>,
    attachment_cache: VecDeque<AttachmentCacheEntry>,
    pub attachment_marked: HashSet<usize>,
    pub attachment_visual_anchor: Option<usize>,
    pub attachment_save_directory: Option<PathBuf>, // persisted received-attachment destination
    /// Reuse the exact three-column local picker from compose for save destinations.
    pub attachment_destination_picker: Option<ComposeFilePicker>,
    pub attachment_new_folder: Option<String>,
    attachment_pending_count: usize,
    attachment_pending_g: bool,
    attachment_smooth_target: Option<usize>,
    attachment_preview_due: Option<(usize, Instant)>,
    attachment_preview_inflight: HashSet<usize>,
    attachment_preview_results: Arc<Mutex<VecDeque<AttachmentPreviewResult>>>,
    attachment_preview_cache: VecDeque<(usize, Result<image::DynamicImage, String>)>,
    attachment_pending: Option<MessageId>,
    /// Correlates an asynchronous MIME attachment check with its worker reply.
    attachment_pending_request_id: Option<u64>,
    attachment_preview: Option<Protocol>,
    attachment_preview_identity: Option<(usize, u16, u16)>,
    compose_file_preview_image: Option<Protocol>,
    compose_file_preview_identity: Option<(PathBuf, u16, u16)>,
    pub help_visible: bool,
    pub help_query: String,
    pub help_selected: usize,
    pub help_scroll: usize,
    pub theme_picker_visible: bool,
    pub theme_query: String,
    pub theme_selected: usize,
    pub theme_scroll: usize,
    pub themes: Vec<Theme>,
    pub theme_index: usize,
    theme_before_picker: usize,
    pub count_prefix: Option<usize>,
    pub visual_anchor: Option<usize>,
    /// Session-only marks for the active account/mailbox. Stable IDs survive
    /// sorting, searching, and pagination; changing folders clears them.
    pub message_marked: HashSet<MessageId>,
    pub visual_selection_style: VisualSelectionStyle,
    pub confirmation: Option<MutationConfirmation>,
    pub detach_confirmation: Option<DetachConfirmation>,
    pub composer: Option<Composer>,
    /// Session-only shared register: reader selections can be pasted into Compose.
    yank_register: Option<YankRegister>,
    pub contacts: ContactBook,
    pub contacts_modal: Option<ContactsModal>,
    pub(crate) crypto_prompt: Option<crypto_actions::CryptoPrompt>,
    contacts_path: PathBuf,
    contacts_writable: bool,
    contacts_autocomplete: bool,
    contacts_learn_inbox: bool,
    contacts_learn_sent: bool,
    contacts_dirty: bool,
    contacts_save_due: Option<Instant>,
    contacts_save_task: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
    pending_compose: Option<PendingCompose>,
    pending_draft: Option<PendingDraft>,
    /// Draft replacement cleanup is tied to the exact APPEND response.
    pending_draft_replacements: HashMap<(usize, u64), DraftSource>,
    /// Only the corresponding worker response may resolve the detached send.
    pending_send: Option<(usize, u64)>,
    // Snapshot the exact submitted message, including attachments, for a
    // durable NeedsReview handoff if the user closes the terminal mid-send.
    pending_send_recovery: Option<crate::outgoing::outbox::QueuedSend>,
    detached_send: Option<DetachedSend>,
    undo_checkpoint_path: Option<PathBuf>,
    contact_undo: VecDeque<contacts::ContactChange>,
    contact_redo: VecDeque<contacts::ContactChange>,
    resumed_draft_account: Option<usize>,
}

#[cfg(test)]
mod attachment_tests;
#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod compose_tests;
#[cfg(test)]
mod contacts_tests;
#[cfg(test)]
mod inbox_poll_tests;
#[cfg(test)]
mod mouse_tests;
#[cfg(test)]
mod mutation_tests;
#[cfg(test)]
mod navigation_tests;
#[cfg(test)]
mod notice_tests;
#[cfg(test)]
mod preview_width_tests;
#[cfg(test)]
mod received_attachment_browser_tests;
#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod test_support;

// Simulate arbitrary worker completion order, disconnections, and reconnections.
// Keep these tests separate from reader/editor behavior tests.
#[cfg(test)]
#[path = "state/sync_regression_tests.rs"]
mod sync_regression_tests;
