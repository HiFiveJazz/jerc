use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Mailboxes,
    Messages,
    Preview,
}

impl Focus {
    #[must_use]
    pub const fn next(self, message_open: bool) -> Self {
        if message_open {
            return Self::Preview;
        }
        Self::Messages
    }

    #[must_use]
    pub const fn previous(self, message_open: bool) -> Self {
        self.next(message_open)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpEntry {
    pub category: &'static str,
    pub key: &'static str,
    pub description: &'static str,
}

/// Color picker order follows FlagColor::ALL, then the clear action.
pub(crate) const FLAG_PICKER_SHORTCUTS: [char; 8] = ['r', 'o', 'y', 'g', 'b', 'p', 'a', 'c'];

/// Terminals send Option as Alt/Meta when configured to do so. Only the
/// presentation changes; command matching remains platform independent.
pub(crate) fn platform_shortcut(key: &str) -> std::borrow::Cow<'_, str> {
    shortcut_for_platform(key, cfg!(target_os = "macos"))
}

fn shortcut_for_platform(key: &str, macos: bool) -> std::borrow::Cow<'_, str> {
    if macos && key.contains("Alt-") {
        std::borrow::Cow::Owned(key.replace("Alt-", "⌥"))
    } else {
        std::borrow::Cow::Borrowed(key)
    }
}

/// Searchable action palette, showing gg/G explicitly while omitting other Vim motions.
/// Categories and the leading shortcut within each category sort alphabetically.
pub const HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Accounts",
        key: "Alt-1 … Alt-9",
        description: "switch directly to an email account",
    },
    HelpEntry {
        category: "Accounts",
        key: "Alt-a",
        description: "add account with setup wizard",
    },
    HelpEntry {
        category: "Accounts",
        key: "Alt-d",
        description: "remove account (confirm)",
    },
    HelpEntry {
        category: "Accounts",
        key: "Alt-n / Alt-p",
        description: "next / previous email account",
    },
    HelpEntry {
        category: "General",
        key: "!",
        description: "inspect notices",
    },
    HelpEntry {
        category: "General",
        key: "?",
        description: "search command palette",
    },
    HelpEntry {
        category: "General",
        key: "Alt-c",
        description: "open the native contacts manager",
    },
    HelpEntry {
        category: "General",
        key: "Alt-i",
        description: "unified cached Inbox",
    },
    HelpEntry {
        category: "General",
        key: "Alt-v",
        description: "OpenPGP fingerprints",
    },
    HelpEntry {
        category: "General",
        key: "Alt-w",
        description: "discover key using WKD",
    },
    HelpEntry {
        category: "General",
        key: "Alt-y",
        description: "view or cancel scheduled email",
    },
    HelpEntry {
        category: "General",
        key: "B",
        description: "toggle new-mail sound",
    },
    HelpEntry {
        category: "General",
        key: "Ctrl-r",
        description: "refresh selected mailbox",
    },
    HelpEntry {
        category: "General",
        key: "n",
        description: "toggle desktop notifications",
    },
    HelpEntry {
        category: "General",
        key: "q / Ctrl-c",
        description: "quit jerc",
    },
    HelpEntry {
        category: "General",
        key: "T",
        description: "open theme picker",
    },
    HelpEntry {
        category: "Global search",
        key: "Ctrl-r",
        description: "refresh cached global matches",
    },
    HelpEntry {
        category: "Global search",
        key: "Enter / Esc",
        description: "open result / finish or close search",
    },
    HelpEntry {
        category: "Global search",
        key: "Up / Down",
        description: "select global result (j/k, counts)",
    },
    HelpEntry {
        category: "Mail actions",
        key: "[",
        description: "add mailbox above",
    },
    HelpEntry {
        category: "Mail actions",
        key: "]",
        description: "add mailbox below",
    },
    HelpEntry {
        category: "Mail actions",
        key: "a",
        description: "archive selected message",
    },
    HelpEntry {
        category: "Mail actions",
        key: "A",
        description: "reply to all recipients",
    },
    HelpEntry {
        category: "Mail actions",
        key: "Alt-r",
        description: "rename current mailbox",
    },
    HelpEntry {
        category: "Mail actions",
        key: "c",
        description: "compose new email",
    },
    HelpEntry {
        category: "Mail actions",
        key: "Ctrl-n",
        description: "resume saved or failed draft",
    },
    HelpEntry {
        category: "Mail actions",
        key: "Ctrl-y",
        description: "redo last mail action",
    },
    HelpEntry {
        category: "Mail actions",
        key: "d",
        description: "delete mail (confirm)",
    },
    HelpEntry {
        category: "Mail actions",
        key: "D",
        description: "delete mail immediately",
    },
    HelpEntry {
        category: "Mail actions",
        key: "f",
        description: "forward message",
    },
    HelpEntry {
        category: "Mail actions",
        key: "L",
        description: "reply to mailing list",
    },
    HelpEntry {
        category: "Mail actions",
        key: "m",
        description: "toggle read/unread",
    },
    HelpEntry {
        category: "Mail actions",
        key: "P",
        description: "apply received Git patch or series",
    },
    HelpEntry {
        category: "Mail actions",
        key: "r / R",
        description: "reply / reply with quotation",
    },
    HelpEntry {
        category: "Mail actions",
        key: "s",
        description: "mark as spam / restore from Junk",
    },
    HelpEntry {
        category: "Mail actions",
        key: "Space",
        description: "toggle mark; Visual marks range",
    },
    HelpEntry {
        category: "Mail actions",
        key: "u",
        description: "undo last mail action or send",
    },
    HelpEntry {
        category: "Mail actions",
        key: "v / V",
        description: "select an inclusive message range",
    },
    HelpEntry {
        category: "Mail actions",
        key: "z",
        description: "choose colored flag",
    },
    HelpEntry {
        category: "Mail actions",
        key: "}",
        description: "remove mailbox (confirm)",
    },
    HelpEntry {
        category: "Message",
        key: "C / Shift-C",
        description: "toggle quote / Git diff colors",
    },
    HelpEntry {
        category: "Message",
        key: "Ctrl-a",
        description: "open received attachments",
    },
    HelpEntry {
        category: "Message",
        key: "e / E",
        description: "export original RFC 5322 message",
    },
    HelpEntry {
        category: "Message",
        key: "Esc",
        description: "close reader/thread or clear marks",
    },
    HelpEntry {
        category: "Message",
        key: "i",
        description: "toggle remote images",
    },
    HelpEntry {
        category: "Message",
        key: "m",
        description: "show full email headers",
    },
    HelpEntry {
        category: "Message",
        key: "o",
        description: "open link under cursor",
    },
    HelpEntry {
        category: "Message",
        key: "O",
        description: "open original HTML in browser",
    },
    HelpEntry {
        category: "Message",
        key: "t",
        description: "toggle HTML / plain-text reader",
    },
    HelpEntry {
        category: "Message",
        key: "y",
        description: "copy selected text",
    },
    HelpEntry {
        category: "Navigation",
        key: "/",
        description: "search cached mailbox",
    },
    HelpEntry {
        category: "Navigation",
        key: "Ctrl-j / Ctrl-k",
        description: "smooth scroll the message list",
    },
    HelpEntry {
        category: "Navigation",
        key: "Enter",
        description: "open selected email",
    },
    HelpEntry {
        category: "Navigation",
        key: "F",
        description: "global cached email search",
    },
    HelpEntry {
        category: "Navigation",
        key: "gg / G",
        description: "first / last message or line",
    },
    HelpEntry {
        category: "Navigation",
        key: "J / K",
        description: "next / previous mailbox",
    },
    HelpEntry {
        category: "Navigation",
        key: "j / k / h / l",
        description: "move list or reader cursor",
    },
    HelpEntry {
        category: "Navigation",
        key: "o",
        description: "expand / collapse thread (list)",
    },
    HelpEntry {
        category: "Navigation",
        key: "O",
        description: "expand / collapse all threads",
    },
    HelpEntry {
        category: "Navigation",
        key: "PageUp / PageDown",
        description: "page through mail",
    },
    HelpEntry {
        category: "Navigation",
        key: "t",
        description: "toggle thread grouping (default on)",
    },
    HelpEntry {
        category: "Scheduled",
        key: "d",
        description: "cancel selected scheduled email",
    },
    HelpEntry {
        category: "Scheduled",
        key: "r",
        description: "refresh scheduled list",
    },
    HelpEntry {
        category: "View",
        key: "Alt-h / Alt-l",
        description: "resize / hide mailbox sidebar",
    },
    HelpEntry {
        category: "View",
        key: "Alt-Shift-h / Alt-Shift-l",
        description: "resize message preview",
    },
    HelpEntry {
        category: "View",
        key: "b",
        description: "show / hide mailbox sidebar",
    },
    HelpEntry {
        category: "View",
        key: "p",
        description: "show / hide split preview",
    },
];

/// Contacts-specific shortcuts shown in the same searchable palette as mail.
/// Keep all discoverability here instead of showing permanent shortcut hints
/// across the contacts list.
/// Context-specific shortcuts for the Notices browser, rendered by the
/// same searchable help palette as Contacts, mail, and attachment views.
pub const NOTICE_HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Window",
        key: "Tab",
        description: "switch notices / toast history",
    },
    HelpEntry {
        category: "Actions",
        key: "d",
        description: "dismiss notices (confirm)",
    },
    HelpEntry {
        category: "Actions",
        key: "D",
        description: "dismiss notices immediately",
    },
    HelpEntry {
        category: "Actions",
        key: "Enter",
        description: "open notice details",
    },
    HelpEntry {
        category: "Navigation",
        key: "Ctrl-j / Ctrl-k",
        description: "smooth scroll notices",
    },
    HelpEntry {
        category: "Navigation",
        key: "gg / G",
        description: "first / last notice",
    },
    HelpEntry {
        category: "Navigation",
        key: "H / M / L",
        description: "top / middle / bottom row",
    },
    HelpEntry {
        category: "Navigation",
        key: "j / k",
        description: "move down / up (counts allowed)",
    },
    HelpEntry {
        category: "Navigation",
        key: "PageUp / PageDown",
        description: "page through notices",
    },
    HelpEntry {
        category: "Search",
        key: "/",
        description: "search notices",
    },
    HelpEntry {
        category: "Selection",
        key: "Space",
        description: "toggle mark / mark visual range",
    },
    HelpEntry {
        category: "Selection",
        key: "v / V",
        description: "select visual notice rows",
    },
    HelpEntry {
        category: "Window",
        key: "?",
        description: "show searchable keybindings",
    },
    HelpEntry {
        category: "Window",
        key: "Esc / q",
        description: "clear marks / back / close",
    },
    HelpEntry { category: "Reader", key: "h / l", description: "move cursor left / right" },
    HelpEntry { category: "Reader", key: "0 / $", description: "start / end of display row" },
    HelpEntry { category: "Reader", key: "v / V", description: "select notice text / lines" },
    HelpEntry { category: "Reader", key: "y", description: "copy selection or full notice" },
    HelpEntry { category: "Reader", key: "w / b", description: "next / previous word" },
    HelpEntry { category: "Reader", key: "{ / }", description: "previous / next paragraph" },
    HelpEntry { category: "Reader", key: "Ctrl-j / Ctrl-k", description: "smooth scroll reader" },
    HelpEntry { category: "Reader", key: "Ctrl-u / Ctrl-d", description: "half-page reader motion" },
];

pub const CONTACT_HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Actions",
        key: "a",
        description: "add a contact",
    },
    HelpEntry {
        category: "Actions",
        key: "d",
        description: "delete selection (confirm)",
    },
    HelpEntry {
        category: "Actions",
        key: "e",
        description: "edit current contact",
    },
    HelpEntry {
        category: "Actions",
        key: "r",
        description: "rename or edit current contact",
    },
    HelpEntry {
        category: "Actions",
        key: "Enter",
        description: "edit or insert into compose",
    },
    HelpEntry {
        category: "Actions",
        key: "f",
        description: "toggle favorite for selection",
    },
    HelpEntry {
        category: "Actions",
        key: "u",
        description: "undo last contact action",
    },
    HelpEntry {
        category: "Actions",
        key: "Ctrl-y",
        description: "redo last contact action",
    },
    HelpEntry {
        category: "Navigation",
        key: "Ctrl-j / Ctrl-k",
        description: "smooth scroll the contact list",
    },
    HelpEntry {
        category: "Navigation",
        key: "gg / G",
        description: "first / last contact",
    },
    HelpEntry {
        category: "Navigation",
        key: "H / M / L",
        description: "top / middle / bottom row",
    },
    HelpEntry {
        category: "Navigation",
        key: "j / k",
        description: "move down / up (counts allowed)",
    },
    HelpEntry {
        category: "Navigation",
        key: "PageUp / PageDown",
        description: "page through contacts",
    },
    HelpEntry {
        category: "Search",
        key: "/",
        description: "fuzzy search contacts",
    },
    HelpEntry {
        category: "Search",
        key: "Enter / Esc",
        description: "finish contact search",
    },
    HelpEntry {
        category: "Selection",
        key: "Space",
        description: "toggle mark; Visual marks range",
    },
    HelpEntry {
        category: "Selection",
        key: "v / V",
        description: "select visual contact rows",
    },
    HelpEntry {
        category: "Window",
        key: "?",
        description: "open searchable keybindings palette",
    },
    HelpEntry {
        category: "Window",
        key: "Esc / q",
        description: "clear selection / close contacts",
    },
];

pub const CONTACT_EDITOR_HELP: &[HelpEntry] = &[
    HelpEntry { category: "Editing", key: "? / F1", description: "help (F1 in insert mode)" },
    HelpEntry { category: "Editing", key: "Tab", description: "switch name and email" },
    HelpEntry { category: "Editing", key: "Enter / Ctrl-s", description: "next field or save" },
    HelpEntry { category: "Editing", key: "Esc", description: "normal mode or cancel" },
    HelpEntry { category: "Editing", key: "i / a / I / A", description: "insert text" },
    HelpEntry { category: "Editing", key: "h / l / w / b / 0 / $", description: "move cursor" },
    HelpEntry { category: "Editing", key: "v / y / d", description: "select, yank or delete" },
    HelpEntry { category: "Editing", key: "Ctrl-w", description: "clear field" },
    HelpEntry { category: "Editing", key: "u / Ctrl-r", description: "undo or redo" },
];

/// Fuzzy ranking shared by the main and contacts keybinding palettes. Preserve
/// the original category/shortcut order when no query is typed.
#[must_use]
pub fn ranked_help_matches(entries: &[HelpEntry], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    // Keep Alt, Option and the displayed glyph searchable on every platform.
    let needle = needle
        .replace("option-", "alt-")
        .replace("option+", "alt-")
        .replace("⌥", "alt-")
        .replace("alt+", "alt-");
    if needle.is_empty() {
        return (0..entries.len()).collect();
    }
    let mut ranked = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            let score = [entry.key, entry.description, entry.category]
                .iter()
                .filter_map(|field| help_field_score(field, &needle))
                .max()?;
            Some((i, score))
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.into_iter().map(|(i, _)| i).collect()
}

fn help_field_score(field: &str, needle: &str) -> Option<i32> {
    let lower = field.to_lowercase();
    if lower == needle {
        return Some(500);
    }
    if lower.starts_with(needle) {
        return Some(350);
    }
    if lower.contains(needle) {
        return Some(250);
    }
    let mut chars = lower.chars().enumerate();
    let mut previous = None;
    let mut score = 0;
    for wanted in needle.chars() {
        let (position, _) = chars.find(|(_, c)| *c == wanted)?;
        score += if previous.is_some_and(|prev| position == prev + 1) {
            15
        } else {
            5
        };
        previous = Some(position);
    }
    Some(score)
}

/// Shortcuts specific to the received-attachment viewer. Navigation uses
/// normal Vim motions; it does not need a permanent on-screen legend.
pub const ATTACHMENT_HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Attachments",
        key: "?",
        description: "search attachment shortcuts",
    },
    HelpEntry {
        category: "Attachments",
        key: "o / Enter",
        description: "open selected attachment externally",
    },
    HelpEntry {
        category: "Attachments",
        key: "s",
        description: "save selected attachments",
    },
    HelpEntry {
        category: "Attachments",
        key: "Space",
        description: "mark or unmark an attachment",
    },
    HelpEntry {
        category: "Attachments",
        key: "a",
        description: "mark or unmark all attachments",
    },
    HelpEntry {
        category: "Attachments",
        key: "v / V",
        description: "select a visual range of attachments",
    },
    HelpEntry {
        category: "Attachments",
        key: "p",
        description: "refresh attachment preview",
    },
    HelpEntry {
        category: "Attachments",
        key: "Esc / q",
        description: "clear selection / close viewer",
    },
];

/// Searchable help for the attachment picker; intentionally not duplicated
/// in the global compose keymap or at the bottom of the picker.
pub const PICKER_HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Browse",
        key: ".",
        description: "toggle hidden files",
    },
    HelpEntry {
        category: "Browse",
        key: "/",
        description: "search files and folders",
    },
    HelpEntry {
        category: "Browse",
        key: "Enter (search)",
        description: "accept a search match",
    },
    HelpEntry {
        category: "Browse",
        key: "~ / d",
        description: "home / Downloads directory",
    },
    HelpEntry {
        category: "General",
        key: "?",
        description: "search picker keybindings",
    },
    HelpEntry {
        category: "General",
        key: "Esc / q",
        description: "exit visual selection / close picker",
    },
    HelpEntry {
        category: "Select",
        key: "Enter",
        description: "attach selection / open a directory",
    },
    HelpEntry {
        category: "Select",
        key: "Space",
        description: "toggle attachment / select range",
    },
    HelpEntry {
        category: "Select",
        key: "v / V",
        description: "start or exit visual range selection",
    },
    HelpEntry {
        category: "Select",
        key: "x",
        description: "review selected attachments",
    },
];

/// Searchable help for choosing where to save received attachments.
/// Kept separate from the Compose file picker because the actions differ.
pub const DESTINATION_HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Actions",
        key: "s",
        description: "save selected attachments here",
    },
    HelpEntry {
        category: "Actions",
        key: "n",
        description: "create a new folder",
    },
    HelpEntry {
        category: "Browse",
        key: "Enter",
        description: "save to selected folder",
    },
    HelpEntry {
        category: "Browse",
        key: "l / →",
        description: "open selected folder",
    },
    HelpEntry {
        category: "Browse",
        key: "h / Backspace",
        description: "go to parent folder",
    },
    HelpEntry {
        category: "Browse",
        key: "~",
        description: "go to home directory",
    },
    HelpEntry {
        category: "Browse",
        key: ".",
        description: "toggle hidden files",
    },
    HelpEntry {
        category: "Navigation",
        key: "j / k",
        description: "move down / up",
    },
    HelpEntry {
        category: "Navigation",
        key: "gg / G",
        description: "first / last folder",
    },
    HelpEntry {
        category: "Navigation",
        key: "Ctrl-j / Ctrl-k",
        description: "smooth scroll 22 rows",
    },
    HelpEntry {
        category: "Window",
        key: "?",
        description: "search destination keybindings",
    },
    HelpEntry {
        category: "Window",
        key: "Esc / q",
        description: "cancel save destination",
    },
];

pub(crate) const PATCH_DIRECTORY_HELP: &[HelpEntry] = &[
    HelpEntry {
        category: "Actions",
        key: "s",
        description: "select current Git repository",
    },
    HelpEntry {
        category: "Actions",
        key: "Enter",
        description: "select highlighted folder as the repository",
    },
    HelpEntry {
        category: "Browse",
        key: "l / →",
        description: "open selected folder",
    },
    HelpEntry {
        category: "Browse",
        key: "h / Backspace",
        description: "go to parent folder",
    },
    HelpEntry {
        category: "Browse",
        key: "~",
        description: "go to home directory",
    },
    HelpEntry {
        category: "Browse",
        key: ".",
        description: "toggle hidden files",
    },
    HelpEntry {
        category: "Navigation",
        key: "j / k",
        description: "move down / up",
    },
    HelpEntry {
        category: "Navigation",
        key: "gg / G",
        description: "first / last folder",
    },
    HelpEntry {
        category: "Navigation",
        key: "Ctrl-j / Ctrl-k",
        description: "smooth scroll 22 rows",
    },
    HelpEntry {
        category: "Window",
        key: "Esc / q",
        description: "cancel repository browser",
    },
];

/// Outgoing-message review shortcuts, separate from the editable draft.
pub const SEND_PREVIEW_HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Review",
        key: "Enter",
        description: "send outgoing email",
    },
    HelpEntry {
        category: "Review",
        key: "s",
        description: "schedule outgoing email",
    },
    HelpEntry {
        category: "Review",
        key: "Esc",
        description: "exit Visual / return to editing",
    },
    HelpEntry {
        category: "Review",
        key: "v / V",
        description: "select text / lines",
    },
    HelpEntry {
        category: "Review",
        key: "y",
        description: "yank selected text",
    },
    HelpEntry {
        category: "Review",
        key: "C",
        description: "toggle quote / diff colors",
    },
    HelpEntry {
        category: "Review",
        key: "j / k / ↑ / ↓",
        description: "move one display row",
    },
    HelpEntry {
        category: "Review",
        key: "Ctrl-j / Ctrl-k",
        description: "neoscroll down / up",
    },
    HelpEntry {
        category: "Review",
        key: "gg / G / {count}G",
        description: "first / last / numbered body row",
    },
    HelpEntry {
        category: "Review",
        key: "h / l / w / b",
        description: "move by character or word",
    },
    HelpEntry {
        category: "Review",
        key: "0 / ^ / $ / Home / End",
        description: "move within current body row",
    },
    HelpEntry {
        category: "Review",
        key: "{ / }",
        description: "previous / next paragraph",
    },
    HelpEntry {
        category: "Review",
        key: "Ctrl-u / Ctrl-d",
        description: "move half a page",
    },
    HelpEntry {
        category: "Review",
        key: "PageUp / PageDown",
        description: "scroll one page",
    },
    HelpEntry {
        category: "Review",
        key: "Mouse wheel",
        description: "scroll one body row up / down",
    },
    HelpEntry {
        category: "Review",
        key: "t",
        description: "toggle plain / HTML",
    },
    HelpEntry {
        category: "Review",
        key: "O",
        description: "open preview in browser",
    },
    HelpEntry {
        category: "Review",
        key: "?",
        description: "search review shortcuts",
    },
];

/// Compose-specific, searchable modal shortcuts. Do not clutter the editor.
pub const COMPOSE_HELP_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        category: "Compose",
        key: "C / Shift-C",
        description: "toggle quote / diff colors",
    },
    HelpEntry {
        category: "Compose",
        key: "?",
        description: "search compose shortcuts",
    },
    HelpEntry {
        category: "Compose",
        key: "Alt-c",
        description: "open contacts for recipients",
    },
    HelpEntry {
        category: "Compose",
        key: "Alt-v",
        description: "verify recipient fingerprint",
    },
    HelpEntry {
        category: "Compose",
        key: "Alt-w",
        description: "discover recipient keys (WKD)",
    },
    HelpEntry {
        category: "Compose",
        key: "Ctrl-j / Ctrl-k",
        description: "next / previous contact suggestion",
    },
    HelpEntry {
        category: "Compose",
        key: "Ctrl-n / Ctrl-p",
        description: "alternate suggestion navigation",
    },
    HelpEntry {
        category: "Compose",
        key: "Tab / Enter (suggestion)",
        description: "accept suggested recipient",
    },
    HelpEntry {
        category: "Compose",
        key: "Ctrl-a",
        description: "open attachment file picker",
    },
    HelpEntry {
        category: "Compose",
        key: "Ctrl-d",
        description: "manage attachments",
    },
    HelpEntry {
        category: "Compose",
        key: "Ctrl-o",
        description: "edit advanced message headers",
    },
    HelpEntry {
        category: "Compose",
        key: "Ctrl-p",
        description: "save to Drafts folder",
    },
    HelpEntry {
        category: "Compose",
        key: "Enter (normal)",
        description: "preview email before sending",
    },
    HelpEntry {
        category: "Compose",
        key: "yy / Y / y$ (normal)",
        description: "yank line or to end of line",
    },
    HelpEntry {
        category: "Compose",
        key: "v / V then y (visual)",
        description: "yank selected text or lines",
    },
    HelpEntry {
        category: "Compose",
        key: "p / P (normal)",
        description: "paste after or before cursor / line",
    },
    HelpEntry {
        category: "Compose",
        key: "p (visual)",
        description: "replace selected text with register",
    },
    HelpEntry {
        category: "Compose",
        key: "Esc / q (normal)",
        description: "save or discard draft on exit",
    },
    HelpEntry {
        category: "Compose",
        key: "Tab / Shift-Tab (normal)",
        description: "next / previous compose field",
    },
    HelpEntry {
        category: "Compose",
        key: "Tab / Shift-Tab (insert)",
        description: "next / previous header without menu",
    },
    HelpEntry {
        category: "Compose",
        key: "Tab (insert, body)",
        description: "insert a literal tab",
    },
    HelpEntry {
        category: "Send preview",
        key: "Enter / Esc",
        description: "send email / return to editor",
    },
    HelpEntry {
        category: "Send preview",
        key: "t / O",
        description: "HTML/plain or browser preview",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Quit,
    Down,
    Up,
    MailboxDown,
    MailboxUp,
    SmoothMailboxDown,
    SmoothMailboxUp,
    SmoothDown,
    SmoothUp,
    PageDown,
    PageUp,
    Top,
    Bottom,
    Open,
    ToggleVisual,
    ToggleMark,
    ToggleSeen,
    Delete,
    DeleteImmediate,
    Archive,
    UndoMail,
    RedoMail,
    ToggleSpam,
    Attachments,
    Search,
    GlobalSearch,
    ToggleThreads,
    OpenThread,
    ToggleSidebar,
    TogglePreviewSplit,
    Refresh,
    NextAccount,
    PreviousAccount,
    SelectAccount(usize),
    ToggleThemePicker,
    ExportRaw,
    ApplyPatch,
    ToggleHelp,
    ToggleHtml,
    ToggleQuotedDiff,
    ToggleImages,
    ToggleNotificationSound,
    ToggleNotifications,
    OpenOriginal,
    Yank,
    Compose,
    Reply,
    ReplyQuoted,
    ReplyAll,
    ReplyList,
    Forward,
    Escape,
    Digit(u8),
    None,
}

#[must_use]
pub fn command_for_key(key: KeyEvent) -> Command {
    // Alt-based shortcuts are portable in most modern terminals and avoid
    // Ctrl-Tab ambiguity. Alt-1 through Alt-9 select a specific account.
    if key.modifiers.contains(KeyModifiers::ALT) {
        return match key.code {
            KeyCode::Char('n') => Command::NextAccount,
            KeyCode::Char('p') => Command::PreviousAccount,
            KeyCode::Char(ch @ '1'..='9') => Command::SelectAccount((ch as u8 - b'1') as usize),
            _ => Command::None,
        };
    }
    if key
        .modifiers
        .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
    {
        return match key.code {
            KeyCode::Char('j') | KeyCode::Char('J') => Command::SmoothMailboxDown,
            KeyCode::Char('k') | KeyCode::Char('K') => Command::SmoothMailboxUp,
            _ => Command::None,
        };
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Command::Quit,
            KeyCode::Char('d') => Command::PageDown,
            KeyCode::Char('u') => Command::PageUp,
            KeyCode::Char('j') => Command::SmoothDown,
            KeyCode::Char('k') => Command::SmoothUp,
            KeyCode::Char('r') => Command::Refresh,
            KeyCode::Char('y') => Command::RedoMail,
            KeyCode::Char('t') => Command::ToggleThreads,
            KeyCode::Char('o') => Command::OpenThread,
            KeyCode::Char('a') => Command::Attachments,
            KeyCode::PageDown => Command::NextAccount,
            KeyCode::PageUp => Command::PreviousAccount,
            _ => Command::None,
        };
    }

    match key.code {
        KeyCode::Char('q') => Command::Quit,
        KeyCode::Char('j') | KeyCode::Down => Command::Down,
        KeyCode::Char('k') | KeyCode::Up => Command::Up,
        KeyCode::Char('J') => Command::MailboxDown,
        KeyCode::Char('K') => Command::MailboxUp,
        KeyCode::Char('g') | KeyCode::Home => Command::Top,
        KeyCode::Char('G') | KeyCode::End => Command::Bottom,
        KeyCode::Char(' ') => Command::ToggleMark,
        KeyCode::PageDown => Command::PageDown,
        KeyCode::PageUp => Command::PageUp,
        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => Command::Open,
        KeyCode::Char('v' | 'V') => Command::ToggleVisual,
        KeyCode::Char('m') => Command::ToggleSeen,
        KeyCode::Char('d') => Command::Delete,
        KeyCode::Char('D') => Command::DeleteImmediate,
        KeyCode::Char('a') => Command::Archive,
        KeyCode::Char('u') => Command::UndoMail,
        KeyCode::Char('s') => Command::ToggleSpam,
        KeyCode::Char('/') => Command::Search,
        KeyCode::Char('F') => Command::GlobalSearch,
        KeyCode::Char('b') => Command::ToggleSidebar,
        KeyCode::Char('p') => Command::TogglePreviewSplit,
        KeyCode::Char('P') => Command::ApplyPatch,
        KeyCode::Char('r') => Command::Reply,
        KeyCode::Char('R') => Command::ReplyQuoted,
        KeyCode::Char('A') => Command::ReplyAll,
        KeyCode::Char('L') => Command::ReplyList,
        KeyCode::Char('f') => Command::Forward,
        KeyCode::Char('T') => Command::ToggleThemePicker,
        KeyCode::Char('e') | KeyCode::Char('E') => Command::ExportRaw,
        KeyCode::Char('?') => Command::ToggleHelp,
        KeyCode::Char('t') => Command::ToggleHtml,
        KeyCode::Char('C') => Command::ToggleQuotedDiff,
        KeyCode::Char('i') => Command::ToggleImages,
        KeyCode::Char('B') => Command::ToggleNotificationSound,
        KeyCode::Char('n') => Command::ToggleNotifications,
        KeyCode::Char('O') => Command::OpenOriginal,
        KeyCode::Char('y') => Command::Yank,
        KeyCode::Char('c') => Command::Compose,
        KeyCode::Esc => Command::Escape,
        KeyCode::Char(ch) if ch.is_ascii_digit() => {
            Command::Digit(ch.to_digit(10).unwrap_or_default() as u8)
        }
        _ => Command::None,
    }
}

#[cfg(test)]
mod tests;
