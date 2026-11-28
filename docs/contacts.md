# Contacts and autocomplete

[← Back to README](../README.md) · [Keybindings](keybindings.md)

Jerc includes a local contacts manager and recipient suggestions./<

## Recipient Suggestions

When composing in **To**, **Cc**, or **Bcc**, type part of a known name or email address. A small popup offers fuzzy-ranked contacts. Use `Ctrl-j` / `Ctrl-k` (or `Ctrl-n` / `Ctrl-p`) to navigate and `Tab` or `Enter` to accept without leaving the recipient field; another Tab with no suggestions advances to the next field. `Esc` dismisses the popup. Open the full Contacts manager with `Alt-c`.

## Contacts Manager

Press **`Alt-c`** from Jerc to open Contacts. The left panel shows names; the right panel shows details. Press `?` for the searchable Contacts keymap.

- `/` filters contacts by name or email. Enter or Escape finishes editing the query.
- `j` / `k`, counts, `gg` / `G`, and `Ctrl-j` / `Ctrl-k` navigate the list.
- `v` / `V` creates a visual range; `Space` marks individual contacts or converts a range into marks.
- `a` adds a contact; `e` edits; `f` toggles favorites; `d` opens a deletion confirmation.
- Marked contacts use checkmarks in place of the usual favorite/saved icon, with a selection gutter beside selected rows.
- While composing, `Enter` can insert selected contacts into the active recipient field.

## Storage and Privacy

On Linux, contact records are typically stored in `~/.local/share/jerc/contacts.json`. They contain names, email addresses, and favorite/source metadata; they are **not end-to-end encrypted**. Storage uses a local JSON database and atomic replacement. Nothing is synced to a contacts service automatically.

Jerc can learn addresses from already-loaded message headers (Inbox senders and Sent recipients) without examining message bodies solely to build contacts. Junk and Trash are excluded. You can disable suggestions or learning:

```toml
[contacts]
autocomplete = true
learn_from_inbox = true
learn_from_sent = true
```
