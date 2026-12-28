# Microsoft Graph backend

Graph is an opt-in alternative to IMAP/SMTP for the signed-in user's
Outlook.com or Exchange Online mailbox. It is implemented directly on the
existing ureq/TLS/JSON stack. No Microsoft SDK, added Cargo dependencies,
additional daemon, or public webhook is required.

## Configuration

Select Microsoft Graph in the setup wizard's provider chooser (if Microsoft
discovery starts an IMAP OAuth login automatically, cancel to return to the
provider chooser). Alternatively add a distinct test account to config.toml:

```toml
[[accounts]]
name = "Outlook Graph"
email = "you@outlook.com"
source = "graph"

[accounts.oauth]
provider = "microsoft"
callback_host = "localhost"
callback_path = "/"
# client_id = "your-registered-public-application-id"
# tenant = "common"
```

The default outgoing transport is Graph; an Outlook-scoped SMTP/IMAP token
must not be mixed into this account. The default credential namespace is
graph, separate from the existing IMAP account's token and disk mail cache.
If the mailbox address and sign-in UPN differ, set imap_username to the
reviewed Microsoft login (the existing incoming-login configuration field).

The registration used for Jerc (JERC_MICROSOFT_CLIENT_ID or the configured
client_id) should allow the intended account types, desktop/public-client
sign-in, the existing loopback redirect, and delegated permissions User.Read,
Mail.ReadWrite and Mail.Send, plus offline_access for refresh. Tenant policy
may require administrator consent even with delegated permissions. Use a
registered app you control; never paste a confidential client secret into a
distributed binary. Only the Microsoft Graph global cloud endpoint is
supported. The backend verifies the authenticated profile before reading mail.

Run:

```sh
cargo run --locked --release -- --oauth-login "Outlook Graph"
cargo run --locked --release -- --oauth-probe "Outlook Graph"
cargo run --locked --release
```

The probe reads the profile and lists folders; it does not send email.

## Behavior

- Folder roles come from Graph's well-known folder identities, not localized
  names. Nested mailboxes retain their hierarchy. Folder create, rename,
  deletion, moves and reversible moves use native Graph operations.
- Lightweight header projection, 100-row maximum pages, opaque nextLink
  continuation, bounded small-folder delta snapshots, shared HTTP pool and
  batches of up to 20 Seen updates. Larger folders are paginated rather
  than fully indexed; delta state is session-only.
- Immutable Graph IDs and distinct account/folder cache generations.
  Global Search and Unified Inbox keep their existing local-cache behavior.
  Local Unicode search remains unchanged; the backend implements Graph search
  for server-query callers. Conversation grouping uses local native IDs.
- MIME reading, export and existing OpenPGP processing; file attachments
  can use independent metadata and streamed downloads. Complex attachment types
  fall back to original MIME. Existing 8 MiB reader / 32 MiB raw limits and
  1 GiB streamed export limit still apply.
- Native MIME draft creation and sendMail, including Bcc on the submission
  envelope and existing HTML/encryption processing. Sent Items is filed by
  Microsoft, not by a duplicate SMTP append. Use copy_to = "auto" (or leave
  it unset); arbitrary Sent copy targets and no-copy mode are not supported
  for MIME Graph submission. Graph payload/attachment limits still apply;
  multipart large-attachment upload sessions are not implemented.
- Outlook's native red follow-up flag is supported; the additional RFC 9979
  color choices have no equivalent in this implementation. Seen changes
  are batched, but existing IMAP-only durable Seen journaling is not extended
  to Graph. Offline cache reads and the existing deferred mutation/outbox
  paths remain available.
- Notifications use Jerc's existing background polling and a bounded latest
  100-message timestamp/ID watermark. An unusually large burst or an old
  message moved to Inbox can be missed; no webhook is registered.
- Graph sends are accepted asynchronously by Microsoft. A successful HTTP
  response does not establish final delivery. Do not retry an uncertain
  submission automatically. Server-side scheduled send is not enabled:
  the existing detached local scheduled-send queue is used. No private
  Outlook API or speculative MAPI deferred-delivery header is used.
- This is the user's primary mailbox only; shared/delegated mailboxes,
  categories, calendar, and remote contacts are outside this backend.

## Validation before release

Use a test account and disposable messages. Compare the same account using
the current IMAP backend and Graph separately.

1. Build and run cargo test --locked --all-features and cargo clippy --locked
   --all-targets --all-features -- -D warnings.
2. Check OAuth consent, profile verification, Inbox plus nested folders,
   counts, Unicode subjects, and paging through more than 100 messages.
3. Read plain, HTML, signed and encrypted mail; check attachments and raw
   export. Create a disposable folder and rename it; move two test messages
   into it, undo, and verify in Outlook on the web.
4. Toggle one and many read flags; test the red follow-up flag. Check a new
   incoming notification and verify that merely opening a message does not
   create another notification.
5. Save a draft. Send a plain message, an attachment, a reply, and a Bcc
   message to test addresses you control. Confirm that no recipient copy
   exposes the Bcc header and only one Sent copy is filed. Test encrypted
   delivery separately with the usual OpenPGP test keys.
6. Open Graph and IMAP independently, compare time to first Inbox page,
   cached startup, first body, refresh, idle CPU and RSS. Compare release
   binary sizes with the same profile/target before and after. Do not infer
   better performance from the transport alone.
7. Schedule a test message and verify that the confirmation reports local
   delivery, not server delivery. Cancel it and check that it never sends.

## Microsoft references

- https://learn.microsoft.com/en-us/graph/permissions-reference
- https://learn.microsoft.com/en-us/graph/api/user-sendmail
- https://learn.microsoft.com/en-us/graph/api/user-post-messages
- https://learn.microsoft.com/en-us/graph/delta-query-messages
- https://learn.microsoft.com/en-us/graph/outlook-immutable-id
- https://learn.microsoft.com/en-us/graph/api/message-list-attachments
