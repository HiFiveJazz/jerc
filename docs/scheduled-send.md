# Scheduled send

Explicit scheduling prefers native JMAP submission if the authenticated
account advertises both FUTURERELEASE and a sufficient maxDelayedSend.
The client sends a positive HOLDFOR parameter on the envelope after upload.
The server's immutable sendAt is then checked. A missing or earlier
sendAt is reported rather than treated as verified. The remote submission
ID and its JMAP account ID are stored in the private outbox for cancellation
and reconciliation. A confirmed native schedule does not need a running
client or an awake device.

An unsupported or over-limit server falls back to the existing durable local
queue. On Unix, a normal TUI quit hands the original session and exclusive
journal lease to the detached background drain as long as a delayed send
remains queued. No second outbox writer, systemd service, or per-account
daemon is required. Keep the device awake and online. Network reconnection
is attempted while a local schedule is pending. Power loss, abrupt process
termination, logout/session cleanup, or lack of a detachable session can
prevent delivery until jerc next starts. Overdue queued messages resume
on startup. A new TUI session can take the lease back.

The journal is marked NeedsReview before a possibly mutating RPC. After
an ambiguous result, the client never sends a second copy or falls back
to ordinary send. Only definite pre-submission unavailability or an
unsupported capability permits deferred local delivery. Server cancellation
uses EmailSubmission/set with undoStatus=canceled. Cancellation does not
automatically remove a Sent copy created on successful submission.
Removing a local account is not a server cancellation.

The current implementation supports native JMAP, not provider-private
Gmail/Outlook/Proton/iCloud APIs or SMTP-only FUTURERELEASE submission.
Microsoft Graph accounts use the durable local scheduler too: Graph sendMail
acceptance is not a documented guarantee of deferred delivery or cancellation.
For Fastmail, configure JMAP rather than IMAP for server scheduling.
Check the advertised limits for each authenticated account; not every
plan or server configuration supports delayed delivery.

## Manual release checks

1. Schedule a disposable self-addressed message for two minutes in the
   future with a JMAP account. Verify that the server confirms sendAt,
   quit normally, and check delivery when due. Verify the server receipt
   appears in Alt-y before the deadline.
2. Schedule a second self-addressed message and cancel via Alt-y. Verify
   the server acknowledgement, then confirm it never arrives.
3. Repeat with an IMAP/SMTP account. Confirm the local fallback notification,
   quit normally, and confirm that delivery occurs when due while the
   machine remains awake and connected.
4. Test reopening the TUI before the deadline, offline/reconnect behavior,
   and termination while an acknowledgement is outstanding. Never test
   ambiguous-send recovery with an important recipient.


## Browser and privacy notes

- `/` filters locally, including Unicode text. Normal paging can fetch
  older summaries, but no server-search result replaces the local matches.
- Global Search and Unified Inbox are bounded cached projections. Vim visual
  ranges and Space marks support `d`/`D` (delete) and `m` (read/unread).
  Actions are grouped by account/folder, and stale identities are skipped.
- OpenPGP previews are decrypted by the bounded background body worker as
  messages near the cursor are fetched. The ordinary selected-body path
  remains a fallback. Decrypted or signed bodies are not persisted to disk.
  The reader uses a shield/check for verified sender identity, a lock/check
  for a valid signature without verified identity, and error or question
  symbols for invalid or unchecked signatures.
- Set `mailbox_icons = true` under `[global]` to opt into Nerd Font mailbox
  glyphs. The default is text-only.
- Pre-1.0 shortcut-to-shortcut alias files are no longer accepted. Generate
  a fresh keymap if you have an old development configuration.
