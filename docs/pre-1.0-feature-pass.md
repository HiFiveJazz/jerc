# Pre-1.0 feature pass (development snapshot)

This is an incremental implementation on the supplied December 27 working tree.
It is **not a verified release**: the editing environment did not have Cargo,
rustc or rustfmt, so the added regression tests have not been compiled or run.

## Try the new flows

| Feature | Shortcut / setting |
|---|---|
| Native IMAP Unicode search | `F`, then a Unicode query such as `subject:日本語` |
| Cross-account cached headers | `Alt-f` |
| Unified cached Inbox | `Alt-i` |
| Mailbox edits | `Alt-m`; enter `create NAME`, `rename NEW_NAME`, or `delete EXACT_SELECTED_NAME` |
| Custom aliases | Copy `keymap.example.toml` to `keymap.toml` alongside your config; restart |
| Account/mailbox signatures | `signature` and inline `mailbox_signatures` map in an account |
| Attachment reminder | Compose review reports mentioned attachments with no files; `Alt-s` sends anyway |
| Schedule | From outgoing review, `Alt-t`; enter RFC3339 with timezone (e.g. 2027-01-02T09:00:00-06:00) |
| Scheduled queue | `Alt-y`; select and press `d`, then `y` to discard a still-queued send |

### Deliberate limits

- Unicode native IMAP search uses UTF-8 non-synchronizing literals only on servers
  advertising LITERAL+ or LITERAL-. Synchronizing literal exchanges and servers
  that reject CHARSET UTF-8 still need implementation/interoperability testing.
- Global search and unified Inbox operate on loaded and warmed cached headers,
  not every server folder or the complete body index. Selection opens the
  original account and mailbox, validating the original protocol generation.
  The view is a navigable modal, not a synthetic writable mailbox.
- Mailbox editing currently supports IMAP and JMAP. IMAP names must be ASCII
  (including server-provided modified UTF-7 names); JMAP supports new root
  mailboxes and leaf renaming. Special folders are protected. Delete requires
  the exact folder name and a server-side empty check; IMAP has no atomic
  conditional-delete operation, so concurrent server delivery remains a risk.
  A rename/delete invalidates cached folder snapshots and nonpending undo history.
- Key aliases apply in mail, reader, normal compose and outgoing review modes.
  They are one-step mappings to existing built-in keys, not a full action-based
  keymap; text-entry and modal confirmation controls are deliberately excluded.
  Existing help lists the canonical bindings; custom aliases are in keymap.toml.
- Signatures are editable body text. The account signature is used unless the
  current mailbox has an exact override; an empty override suppresses it.
- The attachment reminder is an English word heuristic (not semantic detection).
  It ignores quoted text and standard signature blocks. Review remains the
  final authority; it does not inspect message body meaning.
- Scheduled delivery uses the existing durable local outbox, retaining the
  encryption policy and attachments. Jerc must be running at the due time;
  otherwise queued sends resume on the next connected startup. It is not an
  OS scheduler or provider-native deferred delivery. Cancelling discards the
  queued message after confirmation, rather than restoring it to compose.
- No protected subject headers, isolated encrypted Bcc copies, encrypted local
  storage, or post-quantum OpenPGP were added. Anonymous recipient IDs remain
  the default, but can be disabled to support clients that cannot decrypt them.
  Compatibility mode refuses Bcc rather than exposing blind recipient key IDs.

## Storage layout

On Linux these roots follow XDG via the existing dirs crate. The path helpers
in `src/paths.rs` avoid repeatedly assembling the application root. Existing
files are intentionally neither moved nor deleted, and the current stores'
atomic/private write policies remain in place.

- Config: `$XDG_CONFIG_HOME/jerc` (normally `~/.config/jerc`):
  `config.toml`, `keymap.toml`, themes, sounds; existing OAuth token location
  remains for compatibility.
- Cache: `$XDG_CACHE_HOME/jerc` (normally `~/.cache/jerc`):
  mail-index, browser exports, notice acknowledgements. Existing mutation and
  flag journals in mail-index **are not disposable** while operations are pending.
- Machine-local data: `$XDG_DATA_HOME/jerc` (normally `~/.local/share/jerc`):
  credentials, contacts, Autocrypt state, postponed drafts, outgoing queue, undo
  and session lock. The existing POP3 and OAuth base-directory helpers retain
  their explicit path contracts.

A future storage-only patch should move durable mutation journals out of cache,
group per-account state under a consistent identity, and distinguish disposable
cache from persistent data. Do not clear the existing directories while unsent
mail, offline mutations, or credential files are present.

## Validation on the development workstation

Run from the repository root:

```sh
cargo fmt --all
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

Targeted tests include Unicode byte-counted literals and control rejection,
OpenPGP policy defaults and Bcc protection, contextual key aliases, attachment
reminders, and cached cross-account identity handling. In addition to Rust tests,
verify actual IMAP SEARCH on Gmail and Outlook, mailbox edit behavior on test
folders, Thunderbird/OpenKeychain encryption in compatibility mode, sending
after a restart, and scheduled cancellation on a test account before release.
