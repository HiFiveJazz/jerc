use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use io_imap::client::{
    ImapClient, ImapClientError, ImapClientStd, ImapClientStdConnectOptions,
    ImapMailboxWatchStreamOptions,
};
use io_imap::rfc3501::{
    append::ImapMessageAppendOptions,
    copy::{ImapCopyUid, ImapMessageCopyOptions},
    fetch::ImapMessageFetchOptions,
    login::ImapLoginOptions,
    select::ImapMailboxSelectOptions,
    store::ImapMessageStoreOptions,
};
use io_imap::rfc6851::r#move::ImapMessageMoveOptions;
use io_imap::rfc7628::auth_oauthbearer::ImapAuthOauthbearerOptions;
use io_imap::sasl::auth_xoauth2::ImapAuthXoauth2Options;
use io_imap::send::ImapOutput;
use io_imap::types::{
    body::{BodyStructure, SpecificFields},
    command::SelectParameter,
    core::AString,
    extensions::enable::CapabilityEnable,
    fetch::{MacroOrMessageDataItemNames, MessageDataItem, MessageDataItemName, Section},
    flag::{Flag, FlagFetch, FlagNameAttribute, StoreType},
    mailbox::{ListMailbox, Mailbox as ImapMailbox},
    response::Capability,
    sequence::SequenceSet,
    status::{StatusDataItem, StatusDataItemName},
};
use io_imap::watch::{ImapMailboxWatchError, ImapMailboxWatchState};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use url::Url;

use crate::backend::{MailBackend, MailboxSyncHint, MailboxView, MoveUndo, mailbox_sort_key};
mod body;
mod sync;
mod threads;
use self::sync::{decode_list_status, uid_flags, watch_large_mailbox};
use self::threads as imap_threads;
use crate::mail::{
    MAX_BODY_MESSAGE_BYTES, MAX_RAW_MESSAGE_BYTES, parse_body_compact, parse_summary,
};
use crate::model::{
    CacheIdentity, Capabilities, Mailbox, MailboxRole, MessageBody, MessageFlags, MessageId, MessagePage,
};

const IO_TIMEOUT: Duration = Duration::from_secs(90);
const OAUTH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_IDLE_SHADOW_MESSAGES: usize = 3_000;
const IDLE_OPEN_TIMEOUT: Duration = Duration::from_secs(30);

/// io-imap 0.11 can recover individual FETCH fields while reporting the rest
/// in `partial` / `skipped`. A message page is atomic from Jerc's point of
/// view: accepting only the decoded subset can silently drop cached mail or
/// advance pagination past messages the user has never seen.
fn complete_imap_output<T>(output: ImapOutput<T>, operation: &str) -> Result<T> {
    if !output.partial.is_empty() || !output.skipped.is_empty() {
        let missing_items: usize = output.partial.iter().map(|part| part.failed.len()).sum();
        bail!(
            "incomplete IMAP {operation}: {} partially decoded responses ({} missing items), {} undecodable responses; refresh to retry",
            output.partial.len(),
            missing_items,
            output.skipped.len()
        );
    }
    // ALERT response text is intentionally not copied to terminal diagnostics:
    // servers can include untrusted content, and the TUI currently has no
    // dedicated sanitized alert surface.
    Ok(output.data)
}

fn connection_lost(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ImapClientError>()
        .is_some_and(ImapClientError::is_connection_lost)
}

fn advertises(capabilities: &[Capability<'_>], token: &str) -> bool {
    capabilities.iter().any(|capability| capability.to_string().eq_ignore_ascii_case(token))
}

fn summary_fetch_items(compact: bool) -> MacroOrMessageDataItemNames<'static> {
    let fields = [
        "From", "To", "Cc", "Bcc", "Subject", "Date", "Message-ID",
        "In-Reply-To", "References", "Content-Disposition", "Content-Type",
        "MIME-Version", "Autocrypt",
    ].into_iter().map(|field| AString::try_from(field).expect("valid header field"))
        .collect::<Vec<_>>().try_into().expect("nonempty header field list");
    let header = if compact {
        MessageDataItemName::BodyExt {
            section: Some(Section::HeaderFields(None, fields)),
            partial: None,
            peek: true,
        }
    } else {
        MessageDataItemName::Rfc822Header
    };
    vec![
        MessageDataItemName::Uid,
        MessageDataItemName::Flags,
        MessageDataItemName::Rfc822Size,
        header,
        MessageDataItemName::BodyStructure,
    ].into()
}

/// A previous IDLE watch can be resumed only for the identical mailbox.
/// Its 3,000-message cap is enforced again before handing it to io-imap.
fn take_idle_checkpoint(
    checkpoint: &mut Option<(String, ImapMailboxWatchState)>,
    mailbox: &str,
) -> Option<ImapMailboxWatchState> {
    checkpoint.take().and_then(|(name, state)| {
        (name == mailbox && state.flags.len() <= MAX_IDLE_SHADOW_MESSAGES).then_some(state)
    })
}

fn watch_error_label(error: &ImapClientError) -> &'static str {
    if matches!(
        error,
        ImapClientError::MailboxWatch(ImapMailboxWatchError::UidValidityChanged { .. })
    ) {
        "mailbox UIDVALIDITY changed"
    } else if error.is_connection_lost() {
        "connection lost"
    } else {
        "IMAP watcher command failed"
    }
}

/// Reject data at the IMAP stream boundary, before a malicious literal can
/// allocate an arbitrary-sized Vec. The writer is not a disk cache.
struct LimitedMessageWriter {
    bytes: Vec<u8>,
    limit: usize,
}

impl LimitedMessageWriter {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
}

impl Write for LimitedMessageWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other(format!(
                "IMAP message exceeds the {} MiB in-memory limit",
                self.limit / (1024 * 1024)
            )));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImapAuth {
    Password,
    Login,
    OAuthBearer,
    XOAuth2,
}

#[derive(Clone)]
pub struct ImapSource {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    secret: Option<String>,
    pub auth: ImapAuth,
    token_endpoint: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    scope: Option<String>,
    account_oauth: Option<crate::oauth::OAuthSettings>,
}

impl ImapSource {
    #[must_use]
    pub fn supports(source: &str) -> bool {
        source.split_once("://").is_some_and(|(scheme, _)| {
            matches!(
                scheme,
                "imaps"
                    | "imaps+login"
                    | "imaps+oauthbearer"
                    | "imaps+xoauth2"
                    | "imap+starttls"
                    | "imap+starttls+login"
                    | "imap+starttls+oauthbearer"
                    | "imap+starttls+xoauth2"
            )
        })
    }

    pub fn parse(source: &str) -> Result<Self> {
        let url = Url::parse(source).context("parsing IMAP source URI")?;
        let auth = match url.scheme() {
            "imaps" | "imap+starttls" => ImapAuth::Password,
            "imaps+login" | "imap+starttls+login" => ImapAuth::Login,
            "imaps+oauthbearer" | "imap+starttls+oauthbearer" => ImapAuth::OAuthBearer,
            "imaps+xoauth2" | "imap+starttls+xoauth2" => ImapAuth::XOAuth2,
            _ => bail!("unsupported IMAP source scheme"),
        };

        let host = url
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or_else(|| anyhow!("IMAP source has no hostname"))?
            .to_owned();
        let username = decode_component(url.username())?;
        if username.is_empty() {
            bail!("IMAP source has no username");
        }
        let secret = url.password().map(decode_component).transpose()?;

        let mut token_endpoint = None;
        let mut client_id = None;
        let mut client_secret = None;
        let mut scope = None;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "token_endpoint" => token_endpoint = Some(value.into_owned()),
                "client_id" => client_id = Some(value.into_owned()),
                "client_secret" => client_secret = Some(value.into_owned()),
                "scope" => scope = Some(value.into_owned()),
                _ => {}
            }
        }

        if matches!(auth, ImapAuth::OAuthBearer | ImapAuth::XOAuth2)
            && let Some(endpoint) = &token_endpoint
        {
            let parsed = Url::parse(endpoint).context("parsing OAuth token endpoint")?;
            if parsed.scheme() != "https" {
                bail!("OAuth token_endpoint must use https");
            }
        }

        Ok(Self {
            scheme: url.scheme().to_owned(),
            host,
            port: url
                .port()
                .unwrap_or(if url.scheme().starts_with("imap+starttls") {
                    143
                } else {
                    993
                }),
            username,
            secret,
            auth,
            token_endpoint,
            client_id,
            client_secret,
            scope,
            account_oauth: None,
        })
    }

    /// The `imap+starttls` schemes require the STARTTLS upgrade before any
    /// authentication. No plain `imap://` credential scheme is accepted.
    pub fn requires_starttls(&self) -> bool {
        self.scheme.starts_with("imap+starttls")
    }

    /// Separate the transport options from the connection so tests can verify
    /// the mandatory TLS upgrade without depending on a public mail provider.
    fn connection_settings(&self) -> Result<(Url, ImapClientStdConnectOptions)> {
        let transport_scheme = if self.requires_starttls() {
            "imap"
        } else {
            "imaps"
        };
        let url = Url::parse(&format!("{transport_scheme}://{}:{}", self.host, self.port))
            .context("building IMAP connection URL")?;
        let mut options = ImapClientStdConnectOptions::default();
        options.session.starttls = self.requires_starttls();
        Ok((url, options))
    }

    pub fn with_account_oauth(mut self, account: &crate::config::AccountConfig) -> Result<Self> {
        if let Some(settings) = crate::oauth::OAuthSettings::for_account(account)? {
            self.auth = ImapAuth::XOAuth2;
            self.account_oauth = Some(settings);
        }
        Ok(self)
    }

    #[must_use]
    pub fn redacted(&self) -> String {
        format!(
            "{}://{}@{}:{}",
            self.scheme, self.username, self.host, self.port
        )
    }

    fn credential(&self, credential_command: Option<&str>) -> Result<String> {
        if let Some(secret) = &self.secret {
            return Ok(secret.clone());
        }
        if self.account_oauth.is_some() {
            // The OAuth token manager supplies short-lived access tokens.
            // Never read/copy the raw refresh token into an IMAP/SMTP worker
            // just to discard it during XOAUTH2 authentication.
            return Ok(String::new());
        }
        let command = credential_command.ok_or_else(|| {
            anyhow!(
                "IMAP source contains no credential; add a URI password/token or source_cred_cmd"
            )
        })?;
        run_credential_command(command)
    }

    fn access_token(&self, credential: &str) -> Result<String> {
        if let Some(oauth) = &self.account_oauth {
            // Stored refresh tokens can rotate; always read via the OAuth store.
            return oauth.access_token();
        }
        let Some(endpoint) = self.token_endpoint.as_deref() else {
            return Ok(credential.to_owned());
        };

        let mut form: Vec<(&str, &str)> = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", credential),
        ];
        if let Some(value) = self.client_id.as_deref() {
            form.push(("client_id", value));
        }
        if let Some(value) = self.client_secret.as_deref() {
            form.push(("client_secret", value));
        }
        if let Some(value) = self.scope.as_deref() {
            form.push(("scope", value));
        }

        // An OAuth HTTP refresh is distinct from the IMAP SASL round trip.
        // Keep them separate in perf logs so a slow token server is not
        // misdiagnosed as an io-imap / Gmail IMAP delay. Never log secrets.
        let started = Instant::now();
        let refreshed = (|| -> Result<String> {
            let config = ureq::Agent::config_builder()
                .timeout_global(Some(OAUTH_TIMEOUT))
                .https_only(true)
                .build();
            let agent = ureq::Agent::new_with_config(config);
            let mut response = agent
                .post(endpoint)
                .send_form(form)
                .context("exchanging OAuth refresh token")?;
            let token: TokenResponse = response
                .body_mut()
                .read_json()
                .context("decoding OAuth token response")?;
            if token.access_token.is_empty() {
                bail!("OAuth token endpoint returned an empty access token");
            }
            Ok(token.access_token)
        })();
        crate::perf::record(
            "imap_oauth_http_refresh",
            None,
            started.elapsed(),
            refreshed.is_ok(),
        );
        refreshed
    }
}

impl std::fmt::Debug for ImapSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapSource")
            .field("source", &self.redacted())
            .field("auth", &self.auth)
            .field("has_uri_credential", &self.secret.is_some())
            .field("has_token_endpoint", &self.token_endpoint.is_some())
            .field("has_client_id", &self.client_id.is_some())
            .field("has_client_secret", &self.client_secret.is_some())
            .field("has_scope", &self.scope.is_some())
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
}

pub struct ImapBackend {
    source: ImapSource,
    credential_command: Option<String>,
    page_size: usize,
    session: Option<ImapClientStd>,
    selected_mailbox: Option<String>,
    selected_exists: Option<u32>,
    selected_uid_validity: Option<u32>,
    selected_uid_next: Option<u32>,
    server_capabilities: Vec<Capability<'static>>,
    qresync_enabled: Option<bool>,
    compact_headers: bool,
    condstore_enabled: bool,
    page_checkpoint: Option<CacheIdentity>,
    // Derived from the authenticated capability list.
    thread_capabilities: Option<(bool, bool)>,
    thread_snapshot: Option<ImapThreadSnapshot>,
    // Kept only by the dedicated IDLE backend between reconnect attempts.
    // Never persisted, shared with the UI, or reused for another mailbox.
    idle_checkpoint: Option<(String, ImapMailboxWatchState)>,
}

/// The snapshot is mailbox- and UIDVALIDITY-scoped, and only reused for
/// pagination of the same view. An offset-zero refresh always rebuilds it.
struct ImapThreadSnapshot {
    mailbox: String,
    validity: u32,
    view: MailboxView,
    rows: Vec<(u32, Option<String>)>,
    memberships: HashMap<u32, String>,
}

impl std::fmt::Debug for ImapBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapBackend")
            .field("source", &self.source.redacted())
            .field(
                "credential_command",
                &self.credential_command.as_ref().map(|_| "<configured>"),
            )
            .field("page_size", &self.page_size)
            .field("connected", &self.session.is_some())
            .field("selected_mailbox", &self.selected_mailbox)
            .field("selected_exists", &self.selected_exists)
            .finish()
    }
}

impl ImapBackend {
    #[must_use]
    pub fn new(source: ImapSource, credential_command: Option<String>, page_size: usize) -> Self {
        Self {
            source,
            credential_command,
            page_size,
            session: None,
            selected_mailbox: None,
            selected_exists: None,
            selected_uid_validity: None,
            selected_uid_next: None,
            server_capabilities: Vec::new(),
            qresync_enabled: None,
            compact_headers: true,
            condstore_enabled: false,
            page_checkpoint: None,
            thread_capabilities: None,
            thread_snapshot: None,
            idle_checkpoint: None,
        }
    }

    fn session(&mut self) -> Result<&mut ImapClientStd> {
        self.session
            .as_mut()
            .ok_or_else(|| anyhow!("IMAP account is not connected"))
    }

    /// ENABLE is session-scoped and must precede SELECT. Keep this lazy so
    /// the dedicated watcher can negotiate QRESYNC itself.
    fn enable_qresync(&mut self) -> Result<()> {
        if self.qresync_enabled.is_some() {
            return Ok(());
        }
        self.qresync_enabled = Some(false);
        if self.server_capabilities.contains(&Capability::QResync) {
            let token: CapabilityEnable<'static> = "QRESYNC".try_into()
                .expect("valid QRESYNC enable token");
            let requested = vec![token.clone()].try_into().expect("nonempty ENABLE");
            match self.session()?.enable(requested) {
                Ok(enabled) => self.qresync_enabled = Some(enabled.is_some_and(|enabled| enabled.contains(&token))),
                Err(error) if error.is_connection_lost() => return Err(error.into()),
                Err(_) => {}
            }
        }
        Ok(())
    }

    fn select(&mut self, mailbox: &str) -> Result<io_imap::rfc3501::select::ImapMailboxSelectData> {
        self.enable_qresync()?;
        let options = if self.condstore_enabled {
            ImapMailboxSelectOptions { parameters: vec![SelectParameter::CondStore] }
        } else {
            ImapMailboxSelectOptions::default()
        };
        match self.select_with_options(mailbox, options) {
            Err(error) if self.condstore_enabled && !connection_lost(&error) => {
                self.condstore_enabled = false;
                self.select_with_options(mailbox, ImapMailboxSelectOptions::default())
            }
            result => result,
        }
    }

    fn select_with_options(
        &mut self,
        mailbox: &str,
        options: ImapMailboxSelectOptions,
    ) -> Result<io_imap::rfc3501::select::ImapMailboxSelectData> {
        let mailbox_name = mailbox_from_name(mailbox)?;
        self.selected_mailbox = None;
        self.selected_exists = None;
        self.selected_uid_validity = None;
        self.selected_uid_next = None;
        self.page_checkpoint = None;
        let started = Instant::now();
        let selected_result = self.session()?.select(mailbox_name, options)
            .with_context(|| format!("selecting IMAP mailbox {mailbox:?}"));
        crate::perf::record("imap_select", None, started.elapsed(), selected_result.is_ok());
        let selected = complete_imap_output(selected_result?, "SELECT")?;
        self.selected_mailbox = Some(mailbox.to_owned());
        self.selected_exists = selected.exists;
        self.selected_uid_validity = selected.uid_validity.map(|uid| uid.get());
        self.selected_uid_next = selected.uid_next.map(|uid| uid.get());
        Ok(selected)
    }

    fn mailbox_exists(&mut self, mailbox: &str) -> Result<u32> {
        if self.selected_mailbox.as_deref() == Some(mailbox)
            && let Some(exists) = self.selected_exists
        {
            return Ok(exists);
        }
        let selected = self.select(mailbox)?;
        Ok(selected.exists.unwrap_or(0))
    }

    fn note_removed(&mut self, mailbox: &str, count: usize) {
        if self.selected_mailbox.as_deref() == Some(mailbox) {
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            self.selected_exists = self
                .selected_exists
                .map(|exists| exists.saturating_sub(count));
        }
    }

    fn decode_uid(id: &MessageId) -> Result<(u32, u32)> {
        let raw =
            id.0.strip_prefix("imap-uid:")
                .ok_or_else(|| anyhow!("message ID is not an IMAP UID"))?;
        let (validity, uid) = raw
            .split_once(':')
            .context("IMAP message ID is missing UIDVALIDITY")?;
        let validity = validity.parse::<u32>().context("parsing UIDVALIDITY")?;
        let uid = uid.parse::<u32>().context("parsing IMAP UID")?;
        anyhow::ensure!(validity != 0 && uid != 0, "invalid IMAP UID or UIDVALIDITY");
        Ok((validity, uid))
    }

    fn uid_from_id(id: &MessageId) -> Result<u32> {
        Self::decode_uid(id).map(|(_, uid)| uid)
    }

    /// Reject stale cached IDs after SELECT if the server reset this mailbox.
    fn check_uid_generation(&self, id: &MessageId) -> Result<()> {
        let (expected, _) = Self::decode_uid(id)?;
        if self.selected_uid_validity != Some(expected) {
            bail!("mailbox UIDVALIDITY changed; refresh this folder before acting on cached mail");
        }
        Ok(())
    }

    fn check_many_uid_generations(&self, ids: &[MessageId]) -> Result<()> {
        for id in ids {
            self.check_uid_generation(id)?;
        }
        Ok(())
    }

    fn uid_sequence(id: &MessageId) -> Result<SequenceSet> {
        let sequence = Self::uid_from_id(id)?.to_string();
        sequence
            .as_str()
            .try_into()
            .context("building IMAP UID sequence")
    }

    fn uid_sequence_many(ids: &[MessageId]) -> Result<SequenceSet> {
        let text = ids
            .iter()
            .map(Self::uid_from_id)
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .map(|uid| uid.to_string())
            .collect::<Vec<_>>()
            .join(",");
        if text.is_empty() {
            bail!("cannot build an empty IMAP UID sequence");
        }
        text.as_str()
            .try_into()
            .context("building IMAP UID sequence set")
    }

    fn fetch_summary_rows(
        &mut self,
        sequence: SequenceSet,
        options: ImapMessageFetchOptions,
        stage: &'static str,
    ) -> Result<Vec<crate::model::MessageSummary>> {
        let started = Instant::now();
        let fetch = |backend: &mut Self, compact| -> Result<Vec<_>> {
            let fetched = backend.session()?.fetch(
                sequence.clone(), summary_fetch_items(compact), options.clone(),
            )?;
            let fetched = complete_imap_output(fetched, "header FETCH")?;
            // Servers may issue unsolicited FLAGS updates during FETCH.
            // They are not header rows. Ignore only flags/UID-only responses;
            // the callers still validate the requested cardinality and
            // UID identities before publishing a page.
            fetched.values().filter(|items| !unsolicited_flag_update(items.as_ref()))
                .map(|items| {
                    summary_from_fetch(items.as_ref(), backend.selected_uid_validity)
                        .with_context(|| summary_fetch_diagnostic(items.as_ref(), backend.selected_uid_validity))
                }).collect()
        };
        let compact = self.compact_headers;
        let mut result = fetch(self, compact);
        if self.compact_headers && result.as_ref().is_err_and(|error| !connection_lost(error)) {
            result = fetch(self, false);
            if result.is_ok() {
                self.compact_headers = false;
            }
        }
        crate::perf::record(stage, None, started.elapsed(), result.is_ok());
        result
    }

    /// Reuse immutable headers and BODYSTRUCTURE only for server-confirmed
    /// UIDs. A first FLAGS-only FETCH identifies the actual current page;
    /// only unknown UIDs need a header / BODYSTRUCTURE FETCH.
    /// Incomplete results (e.g. EXPUNGE races) trigger the full fallback.
    fn try_incremental_page(
        &mut self,
        exists: u32,
        limit: usize,
        hint: &MailboxSyncHint,
    ) -> Result<Option<MessagePage>> {
        let Some(validity) = hint.identity.uid_validity() else {
            return Ok(None);
        };
        let window = if limit == 0 { self.page_size } else { limit };
        let width = if window == 0 {
            exists
        } else {
            u32::try_from(window).unwrap_or(u32::MAX).min(exists)
        };
        let start = exists.saturating_sub(width.saturating_sub(1)).max(1);
        let range_text = format!("{start}:{exists}");
        let range: SequenceSet = range_text
            .as_str()
            .try_into()
            .context("building incremental IMAP range")?;
        let items: MacroOrMessageDataItemNames<'static> =
            vec![MessageDataItemName::Uid, MessageDataItemName::Flags].into();
        let started = Instant::now();
        let fetched = self
            .session()?
            .fetch(range, items, ImapMessageFetchOptions::default());
        crate::perf::record(
            "imap_fetch_uid_flags",
            None,
            started.elapsed(),
            fetched.is_ok(),
        );
        let fetched = complete_imap_output(fetched?, "FETCH")?;
        if fetched.len() != width as usize {
            return Ok(None);
        }

        let mut seen = HashSet::new();
        let mut current = Vec::with_capacity(fetched.len());
        for items in fetched.values() {
            let Some((uid, flags)) = uid_flags(items.as_ref()) else {
                return Ok(None);
            };
            if !seen.insert(uid) {
                return Ok(None);
            }
            current.push((uid, flags));
        }

        let known = cached_uid_map(validity, &hint.messages);
        let missing = current
            .iter()
            .filter(|(uid, _)| !known.contains_key(uid))
            .map(|(uid, _)| *uid)
            .collect::<Vec<_>>();
        let mut new_summaries = HashMap::new();
        if !missing.is_empty() {
            // UID FETCH is essential: sequence numbers are not stable across
            // EXPUNGE, while UIDVALIDITY+UID unambiguously identify a message.
            let text = missing
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let sequence: SequenceSet = text
                .as_str()
                .try_into()
                .context("building UID FETCH for uncached headers")?;
            let fetched = self.fetch_summary_rows(
                sequence,
                ImapMessageFetchOptions { uid: true, ..Default::default() },
                "imap_fetch_new_headers",
            )?;
            for summary in fetched {
                let uid = Self::uid_from_id(&summary.id)?;
                if new_summaries.insert(uid, summary).is_some() {
                    return Ok(None);
                }
            }
            if new_summaries.len() != missing.len() {
                return Ok(None);
            }
        }

        let Some(messages) = merge_uid_page(validity, &hint.messages, &current, new_summaries)
        else {
            return Ok(None);
        };
        Ok(Some(MessagePage {
            messages,
            offset: 0,
            next_offset: width as usize,
            has_more: start > 1,
        }))
    }

    fn open_mailbox_impl(
        &mut self,
        name: &str,
        offset: usize,
        limit: usize,
        hint: Option<&MailboxSyncHint>,
    ) -> Result<MessagePage> {
        self.thread_snapshot = None;
        self.page_checkpoint = None;
        if offset != 0 {
            let exists = self.mailbox_exists(name)?;
            let validity = self.selected_uid_validity;
            return match self.fetch_full_page(name, exists, offset, limit) {
                Err(error) if !connection_lost(&error) => {
                    let selected = self.select(name)?;
                    anyhow::ensure!(self.selected_uid_validity == validity,
                        "mailbox UIDVALIDITY changed; refresh before paging");
                    self.fetch_full_page(name, selected.exists.unwrap_or(0), offset, limit)
                }
                result => result,
            };
        }
        self.enable_qresync()?;
        let verified = self.verified_hint(hint, limit);
        let mut qresync = false;
        let mut selected = if self.qresync_enabled == Some(true)
            && let Some((cached, sequence)) = &verified
            && let CacheIdentity::ImapSynced { validity, modseq, .. } = &cached.identity
            && let (Some(uid_validity), Some(mod_sequence_value)) =
                (NonZeroU32::new(*validity), NonZeroU64::new(*modseq))
        {
            let options = ImapMailboxSelectOptions { parameters: vec![SelectParameter::QResync {
                uid_validity, mod_sequence_value, known_uids: Some(sequence.clone()), seq_match_data: None,
            }] };
            match self.select_with_options(name, options) {
                Ok(selected) => { qresync = true; selected }
                Err(error) if connection_lost(&error) => return Err(error),
                Err(_) => { self.qresync_enabled = Some(false); self.select(name)? }
            }
        } else {
            self.select(name)?
        };
        let exists = selected.exists.unwrap_or(0);
        if let Some((cached, sequence)) = verified {
            let started = Instant::now();
            let delta = self.try_delta_page(&selected, cached, sequence, qresync);
            crate::perf::record(if qresync { "imap_qresync_reuse" } else { "imap_condstore_reuse" },
                None, started.elapsed(), matches!(&delta, Ok(Some(_))));
            match delta {
                Ok(Some(page)) => {
                    self.remember_page(&selected, &page);
                    return Ok(page);
                }
                Err(error) if connection_lost(&error) => return Err(error),
                _ => {}
            }
        }
        if exists > 0
            && let Some(hint) = hint
            && !hint.messages.is_empty()
            && hint.identity.uid_validity().is_some()
            && self.selected_uid_validity == hint.identity.uid_validity()
            && self.selected_uid_next.zip(hint.uid_next)
                .is_none_or(|(server, previous)| server >= previous)
        {
            let started = Instant::now();
            let candidate = self.try_incremental_page(exists, limit, hint);
            crate::perf::record("imap_incremental_reuse", None, started.elapsed(),
                matches!(&candidate, Ok(Some(_))));
            match candidate {
                Ok(Some(page)) => {
                    self.remember_page(&selected, &page);
                    return Ok(page);
                }
                Err(error) if connection_lost(&error) => return Err(error),
                _ => {}
            }
            // Sequence numbers may have shifted while fetching flags.
            selected = self.select(name)?;
        }
        let page = match self.fetch_full_page(name, selected.exists.unwrap_or(0), offset, limit) {
            Err(error) if !connection_lost(&error) => {
                // Refresh SELECT once if a concurrent flag update/expunge
                // interrupted the window. Never advance an incomplete page.
                selected = self.select(name)?;
                self.fetch_full_page(name, selected.exists.unwrap_or(0), offset, limit)?
            }
            result => result?,
        };
        self.remember_page(&selected, &page);
        Ok(page)
    }

    fn fetch_full_page(
        &mut self,
        name: &str,
        exists: u32,
        offset: usize,
        limit: usize,
    ) -> Result<MessagePage> {
        if exists == 0 || offset >= exists as usize {
            return Ok(MessagePage {
                messages: Vec::new(),
                offset,
                next_offset: offset,
                has_more: false,
            });
        }

        let configured = if limit == 0 { self.page_size } else { limit };
        let window = if configured == 0 {
            exists
        } else {
            u32::try_from(configured).unwrap_or(u32::MAX).min(exists)
        };
        let skipped = u32::try_from(offset).unwrap_or(u32::MAX).min(exists);
        let end = exists.saturating_sub(skipped);
        if end == 0 {
            return Ok(MessagePage {
                messages: Vec::new(),
                offset,
                next_offset: offset,
                has_more: false,
            });
        }
        let start = end.saturating_sub(window.saturating_sub(1)).max(1);
        let sequence_text = format!("{start}:{end}");
        let sequence: SequenceSet = sequence_text
            .as_str()
            .try_into()
            .context("building IMAP fetch range")?;
        let mut messages = self.fetch_summary_rows(
            sequence,
            ImapMessageFetchOptions::default(),
            "imap_fetch_headers",
        ).with_context(|| format!("fetching headers from {name:?}"))?;
        let requested = usize::try_from(end - start + 1).unwrap_or(usize::MAX);
        if messages.len() != requested {
            bail!(
                "incomplete IMAP header FETCH: expected {requested} messages, received {}; refresh to retry",
                messages.len()
            );
        }
        anyhow::ensure!(
            messages.iter().map(|row| &row.id).collect::<HashSet<_>>().len() == requested,
            "duplicate IMAP page UIDs"
        );
        messages.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| b.id.cmp(&a.id)));
        let consumed =
            usize::try_from(end.saturating_sub(start).saturating_add(1)).unwrap_or(usize::MAX);
        let next_offset = offset.saturating_add(consumed);
        Ok(MessagePage {
            messages,
            offset,
            next_offset,
            has_more: start > 1,
        })
    }

    fn ensure_selected(&mut self, mailbox: &str) -> Result<()> {
        if self.selected_mailbox.as_deref() != Some(mailbox) {
            let _ = self.select(mailbox)?;
        }
        Ok(())
    }
}

/// Map only UIDs from the expected mailbox generation.
fn cached_uid_map(
    validity: u32,
    summaries: &[crate::model::MessageSummary],
) -> HashMap<u32, &crate::model::MessageSummary> {
    summaries
        .iter()
        .filter_map(|message| {
            let (generation, uid) = ImapBackend::decode_uid(&message.id).ok()?;
            (generation == validity).then_some((uid, message))
        })
        .collect()
}

/// Pure reconciliation used by the network path and regression tests. Only
/// server-confirmed UIDs are retained, stale flags are overwritten, and each
/// new UID must have a freshly fetched summary. Returns None on any gap.
fn merge_uid_page(
    validity: u32,
    cached: &[crate::model::MessageSummary],
    current: &[(u32, MessageFlags)],
    mut newly_fetched: HashMap<u32, crate::model::MessageSummary>,
) -> Option<Vec<crate::model::MessageSummary>> {
    let known = cached_uid_map(validity, cached);
    let mut seen = HashSet::new();
    let mut messages = Vec::with_capacity(current.len());
    for &(uid, flags) in current {
        if !seen.insert(uid) {
            return None;
        }
        let mut summary = known
            .get(&uid)
            .map(|item| (**item).clone())
            .or_else(|| newly_fetched.remove(&uid))?;
        let (generation, summary_uid) = ImapBackend::decode_uid(&summary.id).ok()?;
        if generation != validity || summary_uid != uid {
            return None;
        }
        summary.flags = flags;
        messages.push(summary);
    }
    messages.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| b.id.cmp(&a.id)));
    Some(messages)
}

fn unsolicited_flag_update(items: &[MessageDataItem<'_>]) -> bool {
    // Unsolicited updates can also include CONDSTORE metadata. A
    // response that carries any summary payload must still be validated.
    items.iter().any(|item| matches!(item, MessageDataItem::Flags(_)))
        && !items.iter().any(|item| matches!(item,
            MessageDataItem::Rfc822Size(_) | MessageDataItem::Rfc822Header(_)
            | MessageDataItem::BodyExt { .. } | MessageDataItem::BodyStructure(_)))
}

fn summary_fetch_diagnostic(items: &[MessageDataItem<'_>], validity: Option<u32>) -> String {
    // Do not log sender-controlled header values, only missing field names.
    let mut missing = Vec::new();
    if validity.is_none_or(|value| value == 0) { missing.push("UIDVALIDITY"); }
    if !items.iter().any(|item| matches!(item, MessageDataItem::Uid(_))) { missing.push("UID"); }
    if !items.iter().any(|item| matches!(item, MessageDataItem::Flags(_))) { missing.push("FLAGS"); }
    if !items.iter().any(|item| matches!(item, MessageDataItem::Rfc822Size(_))) { missing.push("RFC822.SIZE"); }
    if !items.iter().any(|item| matches!(item,
        MessageDataItem::Rfc822Header(_) | MessageDataItem::BodyExt {
            section: Some(Section::HeaderFields(None, _) | Section::Header(None)),
            origin: None, ..
        })) { missing.push("header"); }
    if missing.is_empty() {
        "incomplete IMAP FETCH: headers unavailable or malformed".into()
    } else {
        format!("incomplete IMAP FETCH: missing {}", missing.join(", "))
    }
}

fn summary_from_fetch(
    items: &[MessageDataItem<'_>],
    uid_validity: Option<u32>,
) -> Option<crate::model::MessageSummary> {
    let (mut uid, mut flags, mut size) = (None, None, None);
    let mut headers = None;
    let mut attachment_hints = Vec::new();
    for item in items {
        match item {
            MessageDataItem::Uid(value) => uid = Some(value.get()),
            MessageDataItem::Flags(value) => flags = Some(flags_from_imap(value)),
            MessageDataItem::Rfc822Size(value) => size = Some(u64::from(*value)),
            MessageDataItem::BodyExt {
                section: Some(Section::HeaderFields(None, _) | Section::Header(None)),
                origin: None,
                data,
            } => headers = data.clone().into_option().map(Cow::into_owned),
            MessageDataItem::Rfc822Header(value) => {
                headers = value.clone().into_option().map(Cow::into_owned)
            }
            MessageDataItem::BodyStructure(structure) => {
                collect_bodystructure_attachments(structure, &mut attachment_hints)
            }
            _ => {}
        }
    }
    let (uid, headers) = (uid?, headers?);
    let validity = uid_validity.filter(|validity| *validity != 0)?;
    let id = MessageId(format!("imap-uid:{validity}:{uid}"));
    let mut summary = parse_summary(id, &headers, size?, flags?).ok()?;
    // BODYSTRUCTURE provides no decoded bytes. Prefer named .ics over an
    // additional unnamed calendar alternative in the summary, and let the
    // full MIME parser decide by byte comparison when the email is opened.
    let has_named_calendar = attachment_hints
        .iter()
        .any(|(name, _)| name.to_ascii_lowercase().ends_with(".ics"));
    let attachment_names = attachment_hints
        .into_iter()
        .filter(|(_, unnamed_calendar)| !(has_named_calendar && *unnamed_calendar))
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
    summary.has_attachment_hint |= !attachment_names.is_empty();
    summary.attachment_names_hint = attachment_names.into_boxed_slice();
    Some(summary)
}

impl ImapBackend {
    fn thread_raw(&mut self, command: &str) -> Result<Vec<Vec<u8>>> {
        let command = imap_threads::command(command);
        self.session()?
            .raw(command.as_bytes())
            .context("IMAP native conversation request failed")
    }

    fn gmail_global_ids(&mut self, ids: &[MessageId]) -> Result<Vec<u64>> {
        let requested = ids
            .iter()
            .map(Self::uid_from_id)
            .collect::<Result<HashSet<_>>>()?;
        if requested.len() != ids.len() || ids.is_empty() {
            bail!("invalid Gmail undo selection");
        }
        let sequence = requested
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let response = self.thread_raw(&format!("UID FETCH {sequence} (UID X-GM-MSGID)"))?;
        let groups = imap_threads::gmail_numeric_groups(
            &imap_threads::checked_response(&response)?,
            "X-GM-MSGID",
        )?;
        if groups.len() != ids.len()
            || groups.values().any(|uids| uids.len() != 1)
            || groups.values().flatten().copied().collect::<HashSet<_>>() != requested
        {
            bail!("incomplete Gmail message identity response; refusing unsafe archive");
        }
        Ok(groups.into_keys().collect())
    }

    fn gmail_labels(&mut self, ids: &[MessageId]) -> Result<Vec<(u64, Vec<String>)>> {
        self.check_many_uid_generations(ids)?;
        let requested = ids
            .iter()
            .map(Self::uid_from_id)
            .collect::<Result<HashSet<_>>>()?;
        anyhow::ensure!(
            !requested.is_empty() && requested.len() == ids.len() && requested.len() <= 512,
            "invalid Gmail label selection"
        );
        let sequence = requested
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let response = self.thread_raw(&format!(
            "UID FETCH {sequence} (UID X-GM-MSGID X-GM-LABELS)"
        ))?;
        imap_threads::gmail_label_snapshot(&imap_threads::checked_response(&response)?, &requested)
    }

    fn gmail_lookup(&mut self, mailbox: &str, global_ids: &[u64]) -> Result<Vec<MessageId>> {
        anyhow::ensure!(
            !global_ids.is_empty()
                && global_ids.len() <= 512
                && global_ids.iter().all(|id| *id != 0),
            "invalid Gmail undo identity"
        );
        self.select(mailbox)?;
        let validity = self
            .selected_uid_validity
            .context("missing Gmail UIDVALIDITY")?;
        let mut ids = Vec::new();
        for chunk in global_ids.chunks(32) {
            let query = format!(
                "UID SEARCH {}{}",
                "OR ".repeat(chunk.len().saturating_sub(1)),
                chunk
                    .iter()
                    .map(|id| format!("X-GM-MSGID {id}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            let response = self.thread_raw(&query)?;
            let found = imap_threads::search_uids(&imap_threads::checked_response(&response)?)?;
            anyhow::ensure!(
                found.len() == chunk.len(),
                "Gmail message identity missing or ambiguous"
            );
            ids.extend(
                found
                    .into_iter()
                    .map(|uid| MessageId(format!("imap-uid:{validity}:{uid}"))),
            );
        }
        let verified = self.gmail_global_ids(&ids)?;
        anyhow::ensure!(
            verified.into_iter().collect::<HashSet<_>>()
                == global_ids.iter().copied().collect::<HashSet<_>>(),
            "Gmail message identity changed"
        );
        Ok(ids)
    }

    fn query_conversations(
        &mut self,
        name: &str,
        view: &MailboxView,
        offset: usize,
        limit: usize,
    ) -> Result<MessagePage> {
        if self.thread_capabilities.is_none() {
            let response = self.thread_raw("CAPABILITY")?;
            self.thread_capabilities = Some(imap_threads::capabilities(
                &imap_threads::checked_response(&response)?,
            ));
        }
        let (references, gmail) = self.thread_capabilities.unwrap_or_default();
        anyhow::ensure!(
            matches!(view, MailboxView::Search(_)) || references || gmail,
            "server does not advertise native conversation threading"
        );
        let exists = self.select(name)?.exists.unwrap_or(0) as usize;
        let validity = self
            .selected_uid_validity
            .context("IMAP threading requires UIDVALIDITY")?;
        let seed = match view {
            MailboxView::Thread(id) => {
                let (generation, uid) = Self::decode_uid(&MessageId(id.clone()))?;
                if generation != validity || uid == 0 {
                    return Err(crate::backend::BackendError::new(
                        crate::backend::ErrorKind::StaleState,
                        "stale IMAP conversation message UID",
                    )
                    .into());
                }
                Some(uid)
            }
            _ => None,
        };
        let reuse = offset != 0
            && self
                .thread_snapshot
                .as_ref()
                .is_some_and(|s| s.mailbox == name && s.validity == validity && &s.view == view);
        if !reuse {
            anyhow::ensure!(
                offset == 0,
                "IMAP conversation checkpoint changed; refresh the view"
            );
            let mut rows = Vec::new();
            let mut memberships = HashMap::new();
            if let MailboxView::Search(text) = view {
                let unicode = !text.is_ascii();
                let literals = if unicode {
                    let response = self.thread_raw("CAPABILITY")?;
                    imap_threads::checked_response(&response)?.iter().any(|line| {
                        let mut words = line.split_ascii_whitespace();
                        words.next() == Some("*")
                            && words.next().is_some_and(|word| word.eq_ignore_ascii_case("CAPABILITY"))
                            && words.any(|word| word.eq_ignore_ascii_case("LITERAL+")
                                || word.eq_ignore_ascii_case("LITERAL-"))
                    })
                } else { false };
                let criteria = super::search::imap_criteria(text, gmail, literals)?;
                let charset = if unicode { "CHARSET UTF-8 " } else { "" };
                let response = self.thread_raw(&format!("UID SEARCH {charset}{criteria}"))?;
                rows.extend(
                    imap_threads::search_uids(&imap_threads::checked_response(&response)?)?
                        .into_iter()
                        .map(|uid| (uid, None)),
                );
            } else if let Some(seed) = seed.filter(|_| exists > 0 && gmail) {
                // One exact provider ID, then server search for all members in
                // this mailbox, even when All Mail exceeds our metadata budget.
                let response = self.thread_raw(&format!("UID FETCH {seed} (UID X-GM-THRID)"))?;
                let groups =
                    imap_threads::gmail_groups(&imap_threads::checked_response(&response)?)?;
                let thread = groups
                    .iter()
                    .find(|(_, uids)| uids.as_slice() == [seed])
                    .map(|(id, _)| *id)
                    .context("Gmail conversation ID unavailable")?;
                let response = self.thread_raw(&format!("UID SEARCH X-GM-THRID {thread}"))?;
                let uids = imap_threads::search_uids(&imap_threads::checked_response(&response)?)?;
                anyhow::ensure!(
                    uids.contains(&seed),
                    "Gmail conversation changed during lookup"
                );
                for uid in uids {
                    let id = format!("gmail:{thread}");
                    memberships.insert(uid, id.clone());
                    rows.push((uid, Some(id)));
                }
            } else if exists > 0 {
                anyhow::ensure!(
                    exists <= imap_threads::MAX_THREAD_MESSAGES,
                    "mailbox too large for bounded native conversation list; use cached conversations"
                );
                if gmail {
                    let response = self.thread_raw("UID FETCH 1:* (UID X-GM-THRID)")?;
                    let groups =
                        imap_threads::gmail_groups(&imap_threads::checked_response(&response)?)?;
                    anyhow::ensure!(
                        groups.values().map(Vec::len).sum::<usize>() == exists,
                        "incomplete Gmail conversation metadata; refresh"
                    );
                    for (id, uids) in groups {
                        let thread_id = format!("gmail:{id}");
                        if let Some(uid) = uids.iter().max() {
                            rows.push((*uid, Some(thread_id.clone())));
                        }
                        memberships.extend(uids.into_iter().map(|uid| (uid, thread_id.clone())));
                    }
                } else {
                    let response = self.thread_raw("UID THREAD REFERENCES UTF-8 ALL")?;
                    let groups = imap_threads::references_groups(&imap_threads::checked_response(
                        &response,
                    )?)?;
                    anyhow::ensure!(
                        groups.iter().map(Vec::len).sum::<usize>() == exists,
                        "incomplete IMAP conversation metadata; refresh"
                    );
                    for group in groups {
                        let Some(root) = group.iter().min() else {
                            continue;
                        };
                        let thread_id = format!("imap-ref:{validity}:{root}");
                        if let Some(seed) = seed {
                            if group.contains(&seed) {
                                rows.extend(
                                    group.iter().map(|uid| (*uid, Some(thread_id.clone()))),
                                );
                            }
                        } else if let Some(uid) = group.iter().max() {
                            rows.push((*uid, Some(thread_id.clone())));
                        }
                        memberships.extend(group.into_iter().map(|uid| (uid, thread_id.clone())));
                    }
                    anyhow::ensure!(
                        seed.is_none() || !rows.is_empty(),
                        "IMAP conversation no longer exists"
                    );
                }
            }
            // UIDs are arrival order, so pagination has a stable total order
            // even if RFC 5322 Date headers are missing or malformed.
            rows.sort_unstable_by_key(|row| std::cmp::Reverse(row.0));
            self.thread_snapshot = Some(ImapThreadSnapshot {
                mailbox: name.to_owned(),
                validity,
                view: view.clone(),
                rows,
                memberships,
            });
        }
        let snapshot = self
            .thread_snapshot
            .as_ref()
            .context("missing IMAP thread snapshot")?;
        let total = snapshot.rows.len();
        let limit = if limit == 0 { 100 } else { limit.min(200) };
        let window: Vec<_> = snapshot
            .rows
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();
        let mut messages = Vec::new();
        if !window.is_empty() {
            let text = window
                .iter()
                .map(|(uid, _)| uid.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let sequence: SequenceSet = text
                .as_str()
                .try_into()
                .context("building IMAP conversation UID set")?;
            let fetched = self.fetch_summary_rows(
                sequence,
                ImapMessageFetchOptions { uid: true, ..Default::default() },
                "imap_fetch_thread_headers",
            )?;
            let expected: HashMap<_, _> =
                window.iter().map(|(uid, thread)| (*uid, thread)).collect();
            let mut seen = HashSet::new();
            for mut message in fetched {
                let uid = Self::uid_from_id(&message.id)?;
                let thread = expected
                    .get(&uid)
                    .context("unexpected IMAP conversation UID")?;
                anyhow::ensure!(seen.insert(uid), "duplicate IMAP conversation UID");
                message.thread_id = (**thread).clone();
                messages.push(message);
            }
            anyhow::ensure!(
                messages.len() == window.len(),
                "IMAP conversation changed; refresh"
            );
            messages.sort_unstable_by(|a, b| {
                Self::uid_from_id(&b.id)
                    .unwrap_or(0)
                    .cmp(&Self::uid_from_id(&a.id).unwrap_or(0))
            });
        }
        let next_offset = offset.saturating_add(window.len());
        Ok(MessagePage {
            messages,
            offset,
            next_offset,
            has_more: next_offset < total,
        })
    }

    fn fetch_raw_limited(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        limit: usize,
    ) -> Result<Vec<u8>> {
        self.ensure_selected(mailbox)?;
        self.check_uid_generation(id)?;
        let uid = Self::uid_from_id(id)?;
        let uid = NonZeroU32::new(uid).ok_or_else(|| anyhow!("IMAP UID cannot be zero"))?;
        let mut raw = LimitedMessageWriter::new(limit);
        let started = Instant::now();
        let result = self
            .session()?
            .fetch_body_stream(uid, true, &mut raw)
            .with_context(|| format!("fetching IMAP message UID {uid}"));
        crate::perf::record("imap_fetch_body", None, started.elapsed(), result.is_ok());
        result?;
        if raw.bytes.is_empty() {
            bail!("IMAP server did not return requested UID {uid}");
        }
        Ok(raw.bytes)
    }
}

type MailboxStatusWithUids = ((usize, usize), Option<u32>, Option<u32>);

impl ImapBackend {
    fn status_with_uids(
        &mut self,
        name: &str,
        include_uids: bool,
    ) -> Result<MailboxStatusWithUids> {
        let mailbox = mailbox_from_name(name)?;
        let started = Instant::now();
        let mut requested = vec![StatusDataItemName::Messages, StatusDataItemName::Unseen];
        if include_uids {
            requested.extend([StatusDataItemName::UidNext, StatusDataItemName::UidValidity]);
        }
        let result = (|| -> Result<MailboxStatusWithUids> {
            let output = self
                .session()?
                .status(mailbox, Cow::Owned(requested))
                .with_context(|| format!("reading status for {name:?}"))?;
            let items = complete_imap_output(output, "STATUS")?;
            let (mut total, mut unread) = (None, None);
            let (mut validity, mut next) = (None, None);
            for item in items {
                match item {
                    StatusDataItem::Messages(value) => total = Some(value as usize),
                    StatusDataItem::Unseen(value) => unread = Some(value as usize),
                    StatusDataItem::UidNext(value) => next = Some(value.get()),
                    StatusDataItem::UidValidity(value) => validity = Some(value.get()),
                    _ => {}
                }
            }
            Ok((validate_status_counts(total, unread)?, validity, next))
        })();
        crate::perf::record("imap_status", None, started.elapsed(), result.is_ok());
        if let Err(error) = &result {
            // Fixed, content-free diagnostics distinguish a failed Inbox
            // checkpoint from a count-only request and a lost connection.
            let stage = match (
                include_uids,
                crate::backend::classify(error).is_connection_failure(),
            ) {
                (true, true) => "imap_status_inbox_connection_error",
                (true, false) => "imap_status_inbox_other_error",
                (false, true) => "imap_status_count_connection_error",
                (false, false) => "imap_status_count_other_error",
            };
            crate::perf::record(stage, None, Duration::ZERO, false);
        }
        result
    }
}

fn validate_status_counts(total: Option<usize>, unread: Option<usize>) -> Result<(usize, usize)> {
    let total = total.context("IMAP STATUS omitted MESSAGES")?;
    let unread = unread.context("IMAP STATUS omitted UNSEEN")?;
    if unread > total {
        bail!("IMAP STATUS returned more unread messages than total messages");
    }
    Ok((total, unread))
}

impl MailBackend for ImapBackend {
    fn release_idle_resources(&mut self) {
        self.session = None;
        self.idle_checkpoint = None;
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            server_thread: self
                .thread_capabilities
                .is_some_and(|(references, gmail)| references || gmail),
            ..Capabilities::IMAP_BASIC
        }
    }

    fn query_mailbox(
        &mut self,
        name: &str,
        view: &MailboxView,
        offset: usize,
        limit: usize,
    ) -> Result<MessagePage> {
        self.query_conversations(name, view, offset, limit)
    }

    fn cached_thread_memberships(&self, ids: &[MessageId]) -> HashMap<MessageId, String> {
        let Some(snapshot) = &self.thread_snapshot else {
            return HashMap::new();
        };
        ids.iter()
            .filter_map(|id| {
                let (validity, uid) = Self::decode_uid(id).ok()?;
                if validity != snapshot.validity {
                    return None;
                }
                Some((id.clone(), snapshot.memberships.get(&uid)?.clone()))
            })
            .collect()
    }

    fn connect(&mut self) -> Result<()> {
        // Retire the old TCP/TLS connection before dialing a replacement.
        // A failed login must never leave a stale selected UID generation
        // available to queued operations. Keep the dedicated IDLE checkpoint,
        // which watch_mailbox separately validates against the selected folder.
        self.session = None;
        self.selected_mailbox = None;
        self.selected_exists = None;
        self.selected_uid_validity = None;
        self.selected_uid_next = None;
        self.server_capabilities.clear();
        self.qresync_enabled = None;
        self.compact_headers = true;
        self.condstore_enabled = false;
        self.page_checkpoint = None;
        self.thread_capabilities = None;
        self.thread_snapshot = None;
        let started = Instant::now();
        let credential_result = self.source.credential(self.credential_command.as_deref());
        crate::perf::record(
            "imap_credential",
            None,
            started.elapsed(),
            credential_result.is_ok(),
        );
        let credential = credential_result?;
        let (connect_url, connect_options) = self.source.connection_settings()?;
        // Emit a start marker too. When TCP/TLS/greeting stalls, the matching
        // completion cannot be recorded until connect() returns. This changes
        // logging only; the working io-imap transport remains untouched.
        crate::perf::record("imap_tls_connect_begin", None, Duration::ZERO, true);
        let started = Instant::now();
        let client_result = ImapClientStd::connect(&connect_url, connect_options)
            .context("connecting to IMAP server");
        crate::perf::record(
            "imap_tls_connect",
            None,
            started.elapsed(),
            client_result.is_ok(),
        );
        let (mut client, _) = client_result?;
        client
            .stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .context("setting IMAP read timeout")?;

        crate::perf::record("imap_auth_begin", None, Duration::ZERO, true);
        let started = Instant::now();
        let auth_result = (|| -> Result<Vec<Capability<'static>>> {
            let capabilities = match self.source.auth {
                ImapAuth::Password | ImapAuth::Login => {
                    let sasl_started = Instant::now();
                    let result = client
                        .login(
                            &self.source.username,
                            &credential,
                            ImapLoginOptions::default(),
                        )
                        .context("IMAP authentication failed");
                    crate::perf::record(
                        "imap_login_exchange",
                        None,
                        sasl_started.elapsed(),
                        result.is_ok(),
                    );
                    result?
                }
                ImapAuth::OAuthBearer => {
                    let access_token = self.source.access_token(&credential)?;
                    let sasl_started = Instant::now();
                    let result = client
                        .auth_oauthbearer(
                            &self.source.username,
                            &self.source.host,
                            self.source.port,
                            &access_token,
                            ImapAuthOauthbearerOptions::default(),
                        )
                        .context("IMAP OAUTHBEARER authentication failed");
                    crate::perf::record(
                        "imap_oauthbearer_exchange",
                        None,
                        sasl_started.elapsed(),
                        result.is_ok(),
                    );
                    result?
                }
                ImapAuth::XOAuth2 => {
                    let access_token = self.source.access_token(&credential)?;
                    let sasl_started = Instant::now();
                    let result = client
                        .auth_xoauth2(
                            &self.source.username,
                            &access_token,
                            ImapAuthXoauth2Options::default(),
                        )
                        .context("IMAP XOAUTH2 authentication failed");
                    crate::perf::record(
                        "imap_xoauth2_exchange",
                        None,
                        sasl_started.elapsed(),
                        result.is_ok(),
                    );
                    result?
                }
            };
            Ok(capabilities)
        })();
        crate::perf::record("imap_auth", None, started.elapsed(), auth_result.is_ok());
        let mut capabilities = auth_result?;
        if capabilities.is_empty() {
            match client.capability() {
                Ok(advertised) => capabilities = advertised,
                Err(error) if error.is_connection_lost() => return Err(error.into()),
                Err(_) => {} // Ordinary IMAP remains usable without optional extensions.
            }
        }
        for (token, label) in [
            ("IDLE", "imap_cap_idle"),
            ("CONDSTORE", "imap_cap_condstore"),
            ("QRESYNC", "imap_cap_qresync"),
            ("LIST-STATUS", "imap_cap_list_status"),
            ("COMPRESS=DEFLATE", "imap_cap_compress"),
            ("UTF8=ACCEPT", "imap_cap_utf8"),
        ] {
            crate::perf::record(label, None, Duration::ZERO, advertises(&capabilities, token));
        }
        self.condstore_enabled = capabilities.contains(&Capability::CondStore)
            || capabilities.contains(&Capability::QResync);
        self.thread_capabilities = (!capabilities.is_empty()).then(|| (
            advertises(&capabilities, "THREAD=REFERENCES"),
            advertises(&capabilities, "X-GM-EXT-1"),
        ));
        self.server_capabilities = capabilities;


        self.session = Some(client);
        Ok(())
    }

    fn watch_mailbox(
        &mut self,
        name: &str,
        cancel: &AtomicBool,
        changed: &mut dyn FnMut(),
        healthy: &AtomicBool,
    ) -> Result<()> {
        // io-imap's full watcher retains a UID+FLAGS shadow. Large folders
        // use the event-only IDLE coroutine instead of allocating that map.
        let (total, _) = self.mailbox_status(name)?;
        if cancel.load(Ordering::Relaxed) {
            self.idle_checkpoint = None;
            return Ok(());
        }
        let mailbox = mailbox_from_name(name)?;
        let session = self
            .session
            .take()
            .ok_or_else(|| anyhow!("IMAP not connected"))?;
        let capability = self.server_capabilities.clone();
        if !capability.contains(&Capability::Idle) {
            self.idle_checkpoint = None;
            return Ok(());
        }
        if total > MAX_IDLE_SHADOW_MESSAGES {
            self.idle_checkpoint = None;
            let result = watch_large_mailbox(session, mailbox, cancel, changed, healthy);
            healthy.store(false, Ordering::Release);
            return result;
        }
        let resume_from = take_idle_checkpoint(&mut self.idle_checkpoint, name);
        let started_with_checkpoint = resume_from.is_some();
        let watch = session
            .watch_mailbox(
                mailbox,
                &capability,
                ImapMailboxWatchStreamOptions {
                    shutdown_poll: Duration::from_secs(1),
                    idle_timeout: Some(Duration::from_secs(25 * 60)),
                    poll: None,
                    resume_from,
                },
            )
            .context("starting IMAP IDLE mailbox watcher")?;

        // A created watcher is not necessarily an opened watcher. Wait for
        // EXAMINE to succeed so failures don't masquerade as live sync.
        let opened_at = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                watch
                    .into_state()
                    .context("stopping cancelled IMAP watcher")?;
                return Ok(());
            }
            match watch.wait_opened(Duration::from_millis(250)) {
                Ok(()) => break,
                Err(RecvTimeoutError::Timeout) if opened_at.elapsed() < IDLE_OPEN_TIMEOUT => {}
                Err(RecvTimeoutError::Timeout) => {
                    watch
                        .into_state()
                        .context("stopping unopened IMAP watcher")?;
                    bail!("IMAP IDLE watcher did not open mailbox within 30 seconds");
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let failure = watch.try_recv().ok().and_then(Result::err);
                    watch.into_state().context("stopping failed IMAP watcher")?;
                    if let Some(error) = failure {
                        return Err(anyhow!(
                            "IMAP watcher failed before opening ({}): {error}",
                            watch_error_label(&error)
                        ));
                    }
                    bail!("IMAP watcher ended before opening mailbox");
                }
            }
        }

        healthy.store(true, Ordering::Release);
        // Initial watch baseline doesn't produce change events. Ask the
        // regular worker to reconcile once, ensuring the gap between its
        // last STATUS and this new watch isn't silently missed.
        if !started_with_checkpoint {
            changed();
        }
        let mut error = None;
        while !cancel.load(Ordering::Relaxed) {
            match watch.recv_timeout(Duration::from_secs(1)) {
                Ok(Ok(_)) => changed(),
                Ok(Err(failure)) => {
                    error = Some(failure);
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        healthy.store(false, Ordering::Release);
        // Always join the worker and recover its shadow, including after a
        // broken socket. Never resume after UIDVALIDITY changed.
        let invalid_generation = error.as_ref().is_some_and(|failure| {
            matches!(
                failure,
                ImapClientError::MailboxWatch(ImapMailboxWatchError::UidValidityChanged { .. })
            )
        });
        let state = watch.into_state().context("joining IMAP IDLE watcher")?;
        self.idle_checkpoint = if invalid_generation {
            None
        } else {
            state
                .filter(|checkpoint| checkpoint.flags.len() <= MAX_IDLE_SHADOW_MESSAGES)
                .map(|checkpoint| (name.to_owned(), checkpoint))
        };
        if let Some(failure) = error {
            bail!(
                "IMAP watcher stopped ({}): {failure}",
                watch_error_label(&failure)
            );
        }
        if !cancel.load(Ordering::Relaxed) {
            bail!("IMAP IDLE stream disconnected");
        }
        Ok(())
    }

    fn edit_mailbox(&mut self, edit: &super::MailboxEdit) -> Result<()> {
        use super::MailboxEdit;
        fn quote(name: &str) -> Result<String> {
            anyhow::ensure!(!name.trim().is_empty() && name.len() <= 1024
                && name.is_ascii() && !name.chars().any(char::is_control),
                "IMAP mailbox editing requires a nonempty ASCII/modified UTF-7 name");
            Ok(format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\"")))
        }
        let folders = self.list_mailboxes_without_counts()?;
        if let Some(source) = edit.source() {
            anyhow::ensure!(folders.iter().any(|folder|
                folder.name == source && folder.role == MailboxRole::Other),
                "mailbox unavailable or protected");
        }
        let command = match edit {
            MailboxEdit::Create(name) => format!("CREATE {}", quote(name)?),
            MailboxEdit::Rename { old, new } => format!("RENAME {} {}", quote(old)?, quote(new)?),
            MailboxEdit::Delete(name) => {
                anyhow::ensure!(self.mailbox_status(name)?.0 == 0,
                    "only empty mailboxes can be deleted");
                format!("DELETE {}", quote(name)?)
            }
        };
        let result = self.thread_raw(&command);
        // Never retain selected-folder state after a possible rename/delete,
        // even when the result is ambiguous.
        self.selected_mailbox = None;
        self.selected_uid_validity = None;
        self.thread_snapshot = None;
        imap_threads::checked_response(&result?)?;
        Ok(())
    }

    fn list_mailboxes(&mut self) -> Result<Vec<Mailbox>> {
        if advertises(&self.server_capabilities, "LIST-STATUS") {
            let started = Instant::now();
            let result = self.thread_raw(r#"LIST "" "*" RETURN (STATUS (MESSAGES UNSEEN))"#);
            let result = result.and_then(|raw| decode_list_status(&raw));
            crate::perf::record("imap_list_status", None, started.elapsed(), result.is_ok());
            match result {
                Ok(mailboxes) => return Ok(mailboxes),
                Err(error) if connection_lost(&error) => return Err(error),
                Err(_) => {
                    // Don't retry a misadvertised extension every refresh.
                    self.server_capabilities.retain(|cap| !cap.to_string().eq_ignore_ascii_case("LIST-STATUS"));
                }
            }
        }
        self.list_mailboxes_without_counts()
    }

    fn list_mailboxes_without_counts(&mut self) -> Result<Vec<Mailbox>> {
        let reference: ImapMailbox<'static> = ""
            .to_owned()
            .try_into()
            .context("building LIST reference")?;
        let pattern: ListMailbox<'static> =
            "*".to_owned().try_into().context("building LIST pattern")?;
        let started = Instant::now();
        let names_result = self
            .session()?
            .list(reference, pattern)
            .context("listing IMAP mailboxes");
        crate::perf::record("imap_list", None, started.elapsed(), names_result.is_ok());
        let names = complete_imap_output(names_result?, "LIST")?;

        let mut selectable: Vec<(String, MailboxRole)> = names
            .into_iter()
            .filter(|(_, _, attrs)| mailbox_is_selectable(attrs))
            .map(|(mailbox, _, attrs)| {
                let mailbox_name = mailbox_to_name(&mailbox);
                let role =
                    role_from_attributes(&attrs).unwrap_or_else(|| role_for_name(&mailbox_name));
                (mailbox_name, role)
            })
            .collect();
        selectable.sort_by_key(|a| mailbox_sort_key(&a.0, &a.1));

        Ok(selectable
            .into_iter()
            .map(|(name, role)| Mailbox {
                name,
                role,
                total: 0,
                unread: 0,
                counts_known: false,
            })
            .collect())
    }

    fn mailbox_cache_identity(&self, name: &str) -> Option<CacheIdentity> {
        let validity = self.mailbox_uid_validity(name)?;
        Some(self.page_checkpoint.clone().unwrap_or(CacheIdentity::Imap(validity)))
    }

    fn mailbox_uid_validity(&self, name: &str) -> Option<u32> {
        (self.selected_mailbox.as_deref() == Some(name))
            .then_some(self.selected_uid_validity)
            .flatten()
    }

    fn mailbox_status(&mut self, name: &str) -> Result<(usize, usize)> {
        self.status_with_uids(name, false)
            .map(|(counts, _, _)| counts)
    }

    fn inbox_status(
        &mut self,
        name: &str,
        previous: Option<&super::InboxCheckpoint>,
    ) -> Result<((usize, usize), super::InboxCheck)> {
        use super::{InboxCheck, InboxCheckpoint};
        let (counts, validity, next) = self.status_with_uids(name, true)?;
        let (Some(validity), Some(next)) = (validity, next) else {
            return Ok((counts, InboxCheck::default()));
        };
        let mut check = InboxCheck {
            checkpoint: Some(InboxCheckpoint::Imap { validity, next }),
            ..InboxCheck::default()
        };
        if let Some(InboxCheckpoint::Imap {
            validity: old_validity,
            next: old_next,
        }) = previous
            && *old_validity == validity
            && *old_next < next
            && next - *old_next <= super::notifications::MAX_ARRIVAL_RANGE
        {
            // UIDNEXT may skip numbers. Count actual surviving messages, not
            // the difference between two allocated UID watermarks.
            self.select(name)?;
            if self.selected_uid_validity != Some(validity) {
                return Ok((counts, InboxCheck::default()));
            }
            let range = format!("{}:{}", old_next, next - 1);
            let sequence: SequenceSet = range
                .as_str()
                .try_into()
                .context("building notification UID range")?;
            let fetched = self.session()?.fetch(
                sequence,
                vec![MessageDataItemName::Uid].into(),
                ImapMessageFetchOptions {
                    uid: true,
                    ..Default::default()
                },
            )?;
            let fetched = complete_imap_output(fetched, "notification UID FETCH")?;
            let mut ids = HashSet::new();
            for items in fetched.values() {
                for item in items.as_ref() {
                    if let MessageDataItem::Uid(value) = item {
                        let uid = value.get();
                        if uid >= *old_next && uid < next {
                            ids.insert(uid);
                        }
                    }
                }
            }
            check.count = ids.len();
            check.candidate = ids
                .into_iter()
                .max()
                .map(|uid| MessageId(format!("imap-uid:{validity}:{uid}")));
        }
        Ok((counts, check))
    }

    fn notification_raw(&mut self, mailbox: &str, id: &MessageId) -> Result<Vec<u8>> {
        self.reader_notification(mailbox, id)
    }

    fn mailbox_uid_next(&self, name: &str) -> Option<u32> {
        (self.selected_mailbox.as_deref() == Some(name))
            .then_some(self.selected_uid_next)
            .flatten()
    }

    fn open_mailbox(&mut self, name: &str, offset: usize, limit: usize) -> Result<MessagePage> {
        self.open_mailbox_impl(name, offset, limit, None)
    }

    fn open_mailbox_with_hint(
        &mut self,
        name: &str,
        offset: usize,
        limit: usize,
        hint: Option<MailboxSyncHint>,
    ) -> Result<MessagePage> {
        self.open_mailbox_impl(name, offset, limit, hint.as_ref())
    }

    fn fetch_body(&mut self, mailbox: &str, id: &MessageId) -> Result<MessageBody> {
        self.reader_body(mailbox, id, None)
    }

    fn fetch_body_sized(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        size: Option<u64>,
    ) -> Result<MessageBody> {
        self.reader_body(mailbox, id, size)
    }

    fn list_native_attachments(
        &mut self,
        mailbox: &str,
        id: &MessageId,
    ) -> Result<Option<Vec<super::RemoteAttachment>>> {
        self.large_attachments(mailbox, id)
    }

    fn download_native_attachment_into(
        &mut self,
        mailbox: &str,
        attachment: &super::RemoteAttachment,
        writer: &mut dyn Write,
    ) -> Result<()> {
        self.stream_large_attachment(mailbox, attachment, writer)
    }

    fn fetch_raw(&mut self, mailbox: &str, id: &MessageId) -> Result<Vec<u8>> {
        self.fetch_raw_limited(mailbox, id, MAX_RAW_MESSAGE_BYTES)
    }

    fn export_raw_into(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        writer: &mut dyn Write,
    ) -> Result<()> {
        self.ensure_selected(mailbox)?;
        self.check_uid_generation(id)?;
        let uid = Self::uid_from_id(id)?;
        let uid = NonZeroU32::new(uid).ok_or_else(|| anyhow!("IMAP UID cannot be zero"))?;
        self.session()?
            .fetch_body_stream(uid, true, writer)
            .with_context(|| format!("streaming IMAP message UID {uid} to disk"))?;
        Ok(())
    }

    fn append_message(&mut self, mailbox: &str, raw: &[u8], seen: bool) -> Result<()> {
        let mailbox_name = mailbox_from_name(mailbox)?;
        let options = ImapMessageAppendOptions {
            flags: if seen { vec![Flag::Seen] } else { Vec::new() },
            ..Default::default()
        };
        let (exists, _) = self
            .session()?
            .append(mailbox_name, raw, options)
            .with_context(|| format!("appending message to IMAP mailbox {mailbox:?}"))?;
        if self.selected_mailbox.as_deref() == Some(mailbox)
            && let Some(exists) = exists
        {
            self.selected_exists = Some(exists);
        }
        Ok(())
    }

    fn append_draft(&mut self, mailbox: &str, raw: &[u8]) -> Result<()> {
        let mailbox_name = mailbox_from_name(mailbox)?;
        let options = ImapMessageAppendOptions {
            flags: vec![Flag::Seen, Flag::Draft],
            ..Default::default()
        };
        let (exists, _) = self
            .session()?
            .append(mailbox_name, raw, options)
            .with_context(|| format!("saving draft to IMAP mailbox {mailbox:?}"))?;
        if self.selected_mailbox.as_deref() == Some(mailbox)
            && let Some(exists) = exists
        {
            self.selected_exists = Some(exists);
        }
        Ok(())
    }

    fn validate_flag_identity(
        &mut self,
        mailbox: &str,
        identity: &crate::model::CacheIdentity,
    ) -> Result<()> {
        self.ensure_selected(mailbox)?;
        anyhow::ensure!(
            self.mailbox_cache_identity(mailbox)
                .is_some_and(|current| current.same_generation(identity)),
            "flag mailbox UIDVALIDITY changed"
        );
        Ok(())
    }

    fn set_flag_color(
        &mut self,
        mailbox: &str,
        id: &MessageId,
        color: Option<crate::model::FlagColor>,
    ) -> Result<()> {
        use crate::model::FlagColor;
        self.ensure_selected(mailbox)?;
        self.check_uid_generation(id)?;
        // Only mutate the four relevant flags. Never replace the entire flag list.
        // Add the system flag before (or together with) any color keywords.
        let mut add = Vec::new();
        let mut remove = Vec::new();
        if color.is_some() {
            add.push(Flag::Flagged);
        } else {
            remove.push(Flag::Flagged);
        }
        for (i, keyword) in FlagColor::KEYWORDS.into_iter().enumerate() {
            let flag = Flag::Keyword(keyword.try_into().context("invalid flag color keyword")?);
            if color.is_some_and(|color| color.bit(i)) {
                add.push(flag);
            } else {
                remove.push(flag);
            }
        }
        for (kind, flags) in [(StoreType::Add, add), (StoreType::Remove, remove)] {
            if !flags.is_empty() {
                let sequence = Self::uid_sequence(id)?;
                let output = self.session()?.store(
                    sequence,
                    kind,
                    flags,
                    ImapMessageStoreOptions { uid: true },
                )?;
                complete_imap_output(output, "colored flag STORE")?;
            }
        }
        // Some servers silently ignore unsupported keywords. Verify the
        // actual UID and flags before the UI displays a successful change.
        let sequence = Self::uid_sequence(id)?;
        let output = self.session()?.fetch(
            sequence,
            vec![MessageDataItemName::Uid, MessageDataItemName::Flags].into(),
            ImapMessageFetchOptions {
                uid: true,
                ..Default::default()
            },
        )?;
        let fetched = complete_imap_output(output, "colored flag FETCH")?;
        let expected_uid = Self::uid_from_id(id)?;
        for items in fetched.values() {
            let items = items.as_ref();
            if items
                .iter()
                .any(|item| matches!(item, MessageDataItem::Uid(uid) if uid.get() == expected_uid))
                && let Some(flags) = items.iter().find_map(|item| match item {
                    MessageDataItem::Flags(flags) => Some(flags_from_imap(flags.as_ref())),
                    _ => None,
                })
                && flags.matches_flag_color(color)
            {
                return Ok(());
            }
        }
        bail!("server did not confirm the requested flag color; refresh to see the actual flags")
    }

    fn set_seen(&mut self, mailbox: &str, id: &MessageId, seen: bool) -> Result<()> {
        self.ensure_selected(mailbox)?;
        self.check_uid_generation(id)?;
        let sequence = Self::uid_sequence(id)?;
        let opts = ImapMessageStoreOptions { uid: true };
        let kind = if seen {
            StoreType::Add
        } else {
            StoreType::Remove
        };
        self.session()?
            .store(sequence, kind, vec![Flag::Seen], opts)
            .context("updating IMAP seen flag")?;
        Ok(())
    }

    fn set_seen_batch(
        &mut self,
        mailbox: &str,
        ids: &[MessageId],
        seen: bool,
    ) -> Option<Result<Vec<bool>>> {
        Some((|| {
            self.ensure_selected(mailbox)?;
            for id in ids {
                self.check_uid_generation(id)?;
            }
            let sequence = Self::uid_sequence_many(ids)?;
            let kind = if seen {
                StoreType::Add
            } else {
                StoreType::Remove
            };
            self.session()?
                .store(
                    sequence,
                    kind,
                    vec![Flag::Seen],
                    ImapMessageStoreOptions { uid: true },
                )
                .context("updating IMAP seen flags")?;
            Ok(vec![true; ids.len()])
        })())
    }

    fn delete(&mut self, mailbox: &str, id: &MessageId) -> Result<()> {
        self.ensure_selected(mailbox)?;
        self.check_uid_generation(id)?;
        let sequence = Self::uid_sequence(id)?;
        let opts = ImapMessageStoreOptions { uid: true };
        self.session()?
            .store(sequence.clone(), StoreType::Add, vec![Flag::Deleted], opts)
            .context("marking IMAP message deleted")?;
        self.session()?
            .uid_expunge(sequence)
            .context("expunging IMAP message")?;
        self.note_removed(mailbox, 1);
        Ok(())
    }

    fn delete_many(&mut self, mailbox: &str, ids: &[MessageId]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.ensure_selected(mailbox)?;
        self.check_many_uid_generations(ids)?;
        let sequence = Self::uid_sequence_many(ids)?;
        let opts = ImapMessageStoreOptions { uid: true };
        self.session()?
            .store(sequence.clone(), StoreType::Add, vec![Flag::Deleted], opts)
            .context("marking IMAP messages deleted")?;
        self.session()?
            .uid_expunge(sequence)
            .context("expunging IMAP messages")?;
        self.note_removed(mailbox, ids.len());
        Ok(())
    }

    fn archive_many(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        if is_gmail_archive(&self.source.host, source, destination) {
            // In Gmail, All Mail is a virtual view that already contains INBOX
            // messages. Copy/MOVE into All Mail need not remove the INBOX label.
            // The Gmail IMAP archive operation removes messages from the INBOX
            // by marking only their selected UIDs deleted and expunging those
            // UIDs. This is *not* used for a generic mail server or other folder.
            self.ensure_selected(source)?;
            self.check_many_uid_generations(ids)?;
            let uids = Self::uid_sequence_many(ids)?;
            let options = ImapMessageStoreOptions { uid: true };
            self.session()?
                .store(uids.clone(), StoreType::Add, vec![Flag::Deleted], options)
                .context("marking Gmail INBOX labels for removal")?;
            self.session()?
                .uid_expunge(uids)
                .context("removing Gmail INBOX labels")?;
            self.note_removed(source, ids.len());
            Ok(())
        } else {
            self.move_many(source, destination, ids)
        }
    }

    fn unarchive_many(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        if is_gmail_unarchive(&self.source.host, source, destination) {
            // Adding INBOX in Gmail must not remove the message from the All Mail
            // view, so COPY (add label) instead of MOVE (remove source).
            self.ensure_selected(source)?;
            self.check_many_uid_generations(ids)?;
            let uids = Self::uid_sequence_many(ids)?;
            let options = ImapMessageCopyOptions { uid: true };
            self.session()?
                .copy(uids, mailbox_from_name(destination)?, options)
                .context("restoring Gmail message to INBOX")?;
            Ok(())
        } else {
            self.move_many(source, destination, ids)
        }
    }

    fn move_to(&mut self, source: &str, destination: &str, id: &MessageId) -> Result<()> {
        self.ensure_selected(source)?;
        self.check_uid_generation(id)?;
        let destination_mailbox = mailbox_from_name(destination)?;
        let sequence = Self::uid_sequence(id)?;
        let move_opts = ImapMessageMoveOptions { uid: true };
        if self
            .session()?
            .r#move(sequence.clone(), destination_mailbox.clone(), move_opts)
            .is_ok()
        {
            self.note_removed(source, 1);
            return Ok(());
        }

        let copy_opts = ImapMessageCopyOptions { uid: true };
        self.session()?
            .copy(sequence.clone(), destination_mailbox, copy_opts)
            .with_context(|| format!("copying IMAP message to {destination:?}"))?;
        let store_opts = ImapMessageStoreOptions { uid: true };
        self.session()?
            .store(
                sequence.clone(),
                StoreType::Add,
                vec![Flag::Deleted],
                store_opts,
            )
            .context("marking moved IMAP message deleted")?;
        self.session()?
            .uid_expunge(sequence)
            .context("expunging moved IMAP message")?;
        self.note_removed(source, 1);
        Ok(())
    }

    fn move_many(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.ensure_selected(source)?;
        self.check_many_uid_generations(ids)?;
        let destination_mailbox = mailbox_from_name(destination)?;
        let sequence = Self::uid_sequence_many(ids)?;
        let move_opts = ImapMessageMoveOptions { uid: true };
        if self
            .session()?
            .r#move(sequence.clone(), destination_mailbox.clone(), move_opts)
            .is_ok()
        {
            self.note_removed(source, ids.len());
            return Ok(());
        }

        let copy_opts = ImapMessageCopyOptions { uid: true };
        self.session()?
            .copy(sequence.clone(), destination_mailbox, copy_opts)
            .with_context(|| format!("copying IMAP messages to {destination:?}"))?;
        let store_opts = ImapMessageStoreOptions { uid: true };
        self.session()?
            .store(
                sequence.clone(),
                StoreType::Add,
                vec![Flag::Deleted],
                store_opts,
            )
            .context("marking moved IMAP messages deleted")?;
        self.session()?
            .uid_expunge(sequence)
            .context("expunging moved IMAP messages")?;
        self.note_removed(source, ids.len());
        Ok(())
    }
    fn report_spam_with_undo(
        &mut self, source: &str, destination: &str, ids: &[MessageId], junk: bool,
    ) -> Result<Option<MoveUndo>> {
        if ids.is_empty() || source == destination {
            return Ok(None);
        }
        if !gmail_host(&self.source.host) {
            self.select(source)?;
            self.check_many_uid_generations(ids)?;
            let (desired, opposite) = if junk { ("$Junk", "$NotJunk") } else { ("$NotJunk", "$Junk") };
            let sequence = Self::uid_sequence_many(ids)?;
            for (kind, keyword) in [(StoreType::Add, desired), (StoreType::Remove, opposite)] {
                let keyword = Flag::Keyword(keyword.try_into().context("invalid junk keyword")?);
                let result = self.session()?.store(sequence.clone(), kind, vec![keyword], ImapMessageStoreOptions { uid: true });
                // Keyword support varies. A rejected keyword must not stop
                // the requested folder move. A lost connection must stop it.
                if let Err(error) = result
                    && error.is_connection_lost()
                {
                    return Err(error.into());
                }
            }
        }
        self.move_many_with_undo(source, destination, ids)
    }

    fn move_many_with_undo(
        &mut self,
        source: &str,
        destination: &str,
        ids: &[MessageId],
    ) -> Result<Option<MoveUndo>> {
        if ids.is_empty() || source == destination {
            return Ok(None);
        }
        // Re-select, even if cached as selected, to validate the source generation.
        self.select(source)?;
        self.check_many_uid_generations(ids)?;
        let source_validity = self.selected_uid_validity;
        let gmail_special = if gmail_host(&self.source.host) {
            self.list_mailboxes_without_counts()?.iter().any(|m| {
                (m.name == source || m.name == destination)
                    && (m.name.to_ascii_lowercase().starts_with("[gmail]/")
                        || m.name.to_ascii_lowercase().starts_with("[googlemail]/"))
                    && matches!(m.role, MailboxRole::Trash | MailboxRole::Junk)
            })
        } else {
            false
        };
        let requested = ids
            .iter()
            .map(Self::uid_from_id)
            .collect::<Result<HashSet<_>>>()?;
        let destination_mailbox = mailbox_from_name(destination)?;
        let sequence = Self::uid_sequence_many(ids)?;
        // Do not retry COPY after an ambiguous MOVE failure. Choose the
        // supported operation before sending any mutation.
        let response = self.thread_raw("CAPABILITY")?;
        let lines = imap_threads::checked_response(&response)?;
        let has = |name: &str| {
            lines.iter().any(|line| {
                let mut words = line.split_ascii_whitespace();
                words.next() == Some("*")
                    && words
                        .next()
                        .is_some_and(|w| w.eq_ignore_ascii_case("CAPABILITY"))
                    && words.any(|w| w.eq_ignore_ascii_case(name))
            })
        };
        let native_move = has("MOVE") || has("IMAP4rev2");
        if gmail_special && !native_move {
            bail!("Gmail Trash/Spam move requires native MOVE; refusing unsafe expunge fallback");
        }
        let before = if gmail_special {
            self.gmail_labels(ids).ok()
        } else {
            None
        };
        let copyuid = if native_move {
            self.session()?
                .r#move(
                    sequence,
                    destination_mailbox,
                    ImapMessageMoveOptions { uid: true },
                )
                .context("moving IMAP messages")?
        } else {
            // Without UIDPLUS we cannot safely expunge only the chosen UIDs.
            if !has("UIDPLUS") {
                bail!("IMAP server has neither MOVE nor UIDPLUS; cannot safely move messages");
            }
            let copyuid = self
                .session()?
                .copy(
                    sequence.clone(),
                    destination_mailbox,
                    ImapMessageCopyOptions { uid: true },
                )
                .context("copying IMAP messages")?;
            self.session()?
                .store(
                    sequence.clone(),
                    StoreType::Add,
                    vec![Flag::Deleted],
                    ImapMessageStoreOptions { uid: true },
                )
                .context("marking moved IMAP messages deleted")?;
            self.session()?
                .uid_expunge(sequence)
                .context("expunging moved IMAP messages")?;
            copyuid
        };
        self.note_removed(source, ids.len());
        // Gmail has one message with multiple labels. Never trust a reverse
        // COPYUID alone. Capture the observed post-move labels and global IDs.
        if gmail_host(&self.source.host) {
            if let (Some(before), Some(source_validity)) = (before, source_validity) {
                let global_ids = before.iter().map(|(id, _)| *id).collect::<Vec<_>>();
                // Move completed; failure to obtain a receipt must not repeat it.
                if let Ok(destination_ids) = self.gmail_lookup(destination, &global_ids)
                    && let Some(destination_validity) = self.selected_uid_validity
                    && let Ok(after) = self.gmail_labels(&destination_ids)
                {
                    return Ok(Some(MoveUndo::GmailSpecial {
                        source: source.to_owned(),
                        destination: destination.to_owned(),
                        source_validity,
                        destination_validity,
                        before,
                        after,
                        undone: false,
                    }));
                }
            }
            return Ok(None);
        }
        Ok(source_validity.and_then(|source_validity| {
            let destination_ids = verified_copyuid(&requested, copyuid)?;
            Some(MoveUndo::Imap {
                source: source.to_owned(),
                destination: destination.to_owned(),
                source_validity,
                destination_ids,
            })
        }))
    }

    fn archive_many_with_undo(
        &mut self,
        source: &str,
        destination: &str,
        ids: &[MessageId],
    ) -> Result<Option<MoveUndo>> {
        if ids.is_empty() {
            return Ok(None);
        }
        if !is_gmail_archive(&self.source.host, source, destination) {
            return self.move_many_with_undo(source, destination, ids);
        }
        self.select(source)?;
        self.check_many_uid_generations(ids)?;
        let source_validity = self.selected_uid_validity;
        // X-GM-MSGID is Gmail's stable message identity, not the RFC
        // Message-ID header or X-GM-THRID (which identifies a conversation).
        // If this optional preflight cannot prove all identities, refuse to
        // create a misleading undo receipt, but do not invent a mapping.
        let global_ids = self.gmail_global_ids(ids)?;
        self.archive_many(source, destination, ids)?;
        Ok(
            source_validity.map(|source_validity| MoveUndo::GmailArchive {
                source: source.to_owned(),
                destination: destination.to_owned(),
                source_validity,
                global_ids,
                undone: false,
            }),
        )
    }

    fn undo_move(&mut self, receipt: &MoveUndo) -> Result<Option<MoveUndo>> {
        match receipt {
            MoveUndo::Imap {
                source,
                destination,
                source_validity,
                destination_ids,
            } => {
                if gmail_host(&self.source.host) {
                    bail!("Gmail label moves require a Gmail undo receipt");
                }
                self.select(source)?;
                if self.selected_uid_validity != Some(*source_validity) {
                    bail!("original mailbox generation changed; refusing undo");
                }
                self.select(destination)?;
                self.check_many_uid_generations(destination_ids)?;
                // The selected UIDs must still exist. A successful UID MOVE
                // for nonexistent UIDs otherwise reports success without moving.
                let requested = destination_ids
                    .iter()
                    .map(Self::uid_from_id)
                    .collect::<Result<HashSet<_>>>()?;
                let response = self.thread_raw(&format!(
                    "UID SEARCH UID {}",
                    requested
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                ))?;
                let found = imap_threads::search_uids(&imap_threads::checked_response(&response)?)?;
                if found.into_iter().collect::<HashSet<_>>() != requested {
                    bail!("some moved messages no longer exist in the destination; refusing undo");
                }
                self.move_many_with_undo(destination, source, destination_ids)
            }
            MoveUndo::GmailArchive {
                source,
                destination,
                source_validity,
                global_ids,
                undone,
            } => {
                if !is_gmail_archive(&self.source.host, source, destination) {
                    bail!("Gmail archive identity changed; refusing undo");
                }
                self.select(source)?;
                if self.selected_uid_validity != Some(*source_validity) {
                    bail!("original Gmail mailbox generation changed; refusing undo");
                }
                let lookup = if *undone { source } else { destination };
                self.select(lookup)?;
                let validity = self
                    .selected_uid_validity
                    .context("missing Gmail UIDVALIDITY")?;
                let mut ids = Vec::new();
                // Bounded OR searches avoid one round trip per message and
                // avoid a mailbox-wide scan. Verify all results before COPY.
                for chunk in global_ids.chunks(32) {
                    let query = format!(
                        "UID SEARCH {}{}",
                        "OR ".repeat(chunk.len().saturating_sub(1)),
                        chunk
                            .iter()
                            .map(|id| format!("X-GM-MSGID {id}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    );
                    let response = self.thread_raw(&query)?;
                    let found =
                        imap_threads::search_uids(&imap_threads::checked_response(&response)?)?;
                    if found.len() != chunk.len() {
                        bail!("archived Gmail messages are missing or ambiguous; refusing undo");
                    }
                    ids.extend(
                        found
                            .into_iter()
                            .map(|uid| MessageId(format!("imap-uid:{validity}:{uid}"))),
                    );
                }
                let verified = self.gmail_global_ids(&ids)?;
                if verified.into_iter().collect::<HashSet<_>>()
                    != global_ids.iter().copied().collect::<HashSet<_>>()
                {
                    bail!("Gmail message identity changed; refusing undo");
                }
                // Gmail All Mail is a virtual view. COPY adds INBOX; MOVE
                // would remove unrelated membership from All Mail.
                if *undone {
                    self.archive_many(source, destination, &ids)?;
                } else {
                    self.unarchive_many(destination, source, &ids)?;
                }
                Ok(Some(MoveUndo::GmailArchive {
                    source: source.clone(),
                    destination: destination.clone(),
                    source_validity: *source_validity,
                    global_ids: global_ids.clone(),
                    undone: !*undone,
                }))
            }
            MoveUndo::GmailSpecial {
                source,
                destination,
                source_validity,
                destination_validity,
                before,
                after,
                undone,
            } => {
                anyhow::ensure!(
                    gmail_host(&self.source.host),
                    "Gmail account changed; refusing replay"
                );
                let (from, to, from_validity, to_validity, expected, target) = if *undone {
                    (
                        source,
                        destination,
                        source_validity,
                        destination_validity,
                        before,
                        after,
                    )
                } else {
                    (
                        destination,
                        source,
                        destination_validity,
                        source_validity,
                        after,
                        before,
                    )
                };
                // Both folders must still refer to the same generation.
                self.select(to)?;
                anyhow::ensure!(
                    self.selected_uid_validity == Some(*to_validity),
                    "Gmail destination generation changed; refusing replay"
                );
                let globals = expected.iter().map(|(id, _)| *id).collect::<Vec<_>>();
                let ids = self.gmail_lookup(from, &globals)?;
                anyhow::ensure!(
                    self.selected_uid_validity == Some(*from_validity)
                        && self.gmail_labels(&ids)? == *expected,
                    "Gmail labels changed since the action; refusing replay"
                );
                let response = self.thread_raw("CAPABILITY")?;
                let native = imap_threads::checked_response(&response)?
                    .iter()
                    .any(|line| {
                        let mut words = line.split_ascii_whitespace();
                        words.next() == Some("*")
                            && words
                                .next()
                                .is_some_and(|w| w.eq_ignore_ascii_case("CAPABILITY"))
                            && words.any(|w| {
                                w.eq_ignore_ascii_case("MOVE")
                                    || w.eq_ignore_ascii_case("IMAP4rev2")
                            })
                    });
                anyhow::ensure!(
                    native,
                    "Gmail replay requires native MOVE; no expunge fallback"
                );
                let sequence = Self::uid_sequence_many(&ids)?;
                self.session()?
                    .r#move(
                        sequence,
                        mailbox_from_name(to)?,
                        ImapMessageMoveOptions { uid: true },
                    )
                    .context("reversing Gmail special-folder move")?;
                self.note_removed(from, ids.len());
                let restored = self.gmail_lookup(to, &globals)?;
                // Do not overwrite labels that another client may have changed.
                // If Gmail did not restore the exact original membership, report
                // the partial result and do not produce a misleading redo receipt.
                anyhow::ensure!(
                    self.selected_uid_validity == Some(*to_validity)
                        && self.gmail_labels(&restored)? == *target,
                    "Gmail moved the messages but did not restore all original labels; check the destination"
                );
                Ok(Some(MoveUndo::GmailSpecial {
                    source: source.clone(),
                    destination: destination.clone(),
                    source_validity: *source_validity,
                    destination_validity: *destination_validity,
                    before: before.clone(),
                    after: after.clone(),
                    undone: !*undone,
                }))
            }
            _ => bail!("undo receipt is not for this IMAP backend"),
        }
    }
}

fn verified_copyuid(
    requested: &HashSet<u32>,
    copyuid: Option<ImapCopyUid>,
) -> Option<Vec<MessageId>> {
    let copyuid = copyuid?;
    let validity = copyuid.uid_validity;
    if validity == 0 || copyuid.count() != requested.len() as u64 {
        return None;
    }
    let mut source = HashSet::with_capacity(requested.len());
    let mut destination = HashSet::with_capacity(requested.len());
    let mut ids = Vec::with_capacity(requested.len());
    for (from, to) in copyuid.pairs() {
        let (from, to) = (from.get(), to.get());
        if !requested.contains(&from) || !source.insert(from) || !destination.insert(to) {
            return None;
        }
        ids.push(MessageId(format!("imap-uid:{validity}:{to}")));
    }
    (source.len() == requested.len()).then_some(ids)
}

// Gmail's All Mail is a view, not a separate message store. Do not apply
// these label semantics to arbitrary IMAP servers or user-created Archive dirs.
fn gmail_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "imap.gmail.com" | "imap.googlemail.com"
    )
}
fn gmail_all_mail(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.starts_with("[gmail]/") || lower.starts_with("[googlemail]/"))
        && lower.ends_with("all mail")
}
fn is_gmail_archive(host: &str, source: &str, destination: &str) -> bool {
    gmail_host(host) && source.eq_ignore_ascii_case("INBOX") && gmail_all_mail(destination)
}
fn is_gmail_unarchive(host: &str, source: &str, destination: &str) -> bool {
    gmail_host(host) && gmail_all_mail(source) && destination.eq_ignore_ascii_case("INBOX")
}

fn decode_component(raw: &str) -> Result<String> {
    percent_decode_str(raw)
        .decode_utf8()
        .map(|decoded| decoded.into_owned())
        .context("decoding percent-encoded IMAP source field")
}

fn mailbox_from_name(name: &str) -> Result<ImapMailbox<'static>> {
    name.to_owned()
        .try_into()
        .map_err(|error| anyhow!("invalid IMAP mailbox {name:?}: {error}"))
}

fn mailbox_to_name(mailbox: &ImapMailbox<'_>) -> String {
    match mailbox {
        ImapMailbox::Inbox => "INBOX".to_owned(),
        ImapMailbox::Other(other) => String::from_utf8_lossy(other.as_ref()).into_owned(),
    }
}

pub(super) fn run_credential_command(command: &str) -> Result<String> {
    crate::credentials::run_credential_command(command)
}

/// MIME structure is available in the same header FETCH. A multipart/mixed
/// wrapper alone is not proof of any attachment. Only parts with an attachment
/// disposition, or a genuine filename/name parameter, count. This deliberately
/// does not count remote <img> URLs or CID inline images with no filename.
fn collect_bodystructure_attachments(
    structure: &BodyStructure<'_>,
    names: &mut Vec<(String, bool)>,
) {
    match structure {
        BodyStructure::Multi { bodies, .. } => {
            for part in bodies.as_ref().iter() {
                collect_bodystructure_attachments(part, names);
            }
        }
        BodyStructure::Single {
            body,
            extension_data,
        } => {
            let disposition = extension_data
                .as_ref()
                .and_then(|data| data.tail.as_ref())
                .and_then(|data| data.disposition.as_ref());
            let is_file = disposition.is_some_and(|(kind, _)| {
                let bytes: &[u8] = kind.as_ref();
                bytes.eq_ignore_ascii_case(b"attachment")
            });
            let filename = disposition
                .into_iter()
                .flat_map(|(_, pairs)| pairs.iter())
                .chain(body.basic.parameter_list.iter())
                .find(|(key, _)| {
                    let bytes: &[u8] = key.as_ref();
                    bytes.eq_ignore_ascii_case(b"filename") || bytes.eq_ignore_ascii_case(b"name")
                })
                .map(|(_, value)| {
                    let bytes: &[u8] = value.as_ref();
                    String::from_utf8_lossy(bytes).to_string()
                })
                .filter(|name| !name.trim().is_empty());
            // An inline image used in an HTML email is not a user-facing
            // attachment even when the sender provided a name parameter.
            let inline = disposition.is_some_and(|(kind, _)| {
                let bytes: &[u8] = kind.as_ref();
                bytes.eq_ignore_ascii_case(b"inline")
            });
            let inline_image = matches!(&body.specific,
            SpecificFields::Basic { r#type, .. } if {
                let bytes: &[u8] = r#type.as_ref();
                bytes.eq_ignore_ascii_case(b"image")
            });
            if is_file || (filename.is_some() && !(inline && inline_image)) {
                let unnamed = filename.is_none();
                let name = filename.unwrap_or_else(|| format!("attachment-{}", names.len() + 1));
                // Never treat MIME filenames as filesystem paths.
                let safe = name.rsplit(['/', '\\']).next().unwrap_or(&name);
                // An unnamed text/calendar part often duplicates a named
                // .ics part (Google Calendar). Keep the type information to
                // avoid inventing a second filename in the initial summary.
                let unnamed_calendar = unnamed
                    && matches!(&body.specific,
                    SpecificFields::Text { subtype, .. } if {
                        let sub: &[u8] = subtype.as_ref();
                        sub.eq_ignore_ascii_case(b"calendar")
                    });
                names.push((safe.to_owned(), unnamed_calendar));
            }
        }
    }
}

fn flags_from_imap(flags: &[FlagFetch<'_>]) -> MessageFlags {
    let mut out = MessageFlags::empty();
    for flag in flags {
        let FlagFetch::Flag(flag) = flag else {
            continue;
        };
        match flag {
            Flag::Seen => out.set(MessageFlags::SEEN, true),
            Flag::Answered => out.set(MessageFlags::ANSWERED, true),
            Flag::Flagged => out.set(MessageFlags::FLAGGED, true),
            Flag::Deleted => out.set(MessageFlags::DELETED, true),
            Flag::Draft => out.set(MessageFlags::DRAFT, true),
            Flag::Keyword(name) if name.as_ref().eq_ignore_ascii_case("$Forwarded") => {
                out.set(MessageFlags::FORWARDED, true);
            }
            Flag::Keyword(name) => out.set_color_keyword(name.as_ref()),
            _ => {}
        }
    }
    out
}

/// LIST-EXTENDED can return hierarchy placeholders tagged NonExistent
/// without also emitting NoSelect (RFC 5258, section 3.4).
fn mailbox_is_selectable(attributes: &[FlagNameAttribute<'_>]) -> bool {
    !attributes.iter().any(|attribute| {
        matches!(attribute, FlagNameAttribute::Noselect)
            || attribute.to_string().eq_ignore_ascii_case("\\NonExistent")
    })
}

fn role_from_attributes(attributes: &[FlagNameAttribute<'_>]) -> Option<MailboxRole> {
    for attribute in attributes {
        match attribute.to_string().to_ascii_lowercase().as_str() {
            "\\sent" => return Some(MailboxRole::Sent),
            "\\drafts" => return Some(MailboxRole::Drafts),
            "\\trash" => return Some(MailboxRole::Trash),
            "\\archive" | "\\all" => return Some(MailboxRole::Archive),
            "\\junk" => return Some(MailboxRole::Junk),
            _ => {}
        }
    }
    None
}

fn role_for_name(name: &str) -> MailboxRole {
    let lower = name.to_ascii_lowercase();
    if lower == "inbox" {
        MailboxRole::Inbox
    } else if lower.contains("sent") {
        MailboxRole::Sent
    } else if lower.contains("draft") {
        MailboxRole::Drafts
    } else if lower.contains("trash") || lower.contains("deleted") {
        MailboxRole::Trash
    } else if lower.contains("archive") || lower.contains("all mail") {
        MailboxRole::Archive
    } else if lower.contains("junk") || lower.contains("spam") {
        MailboxRole::Junk
    } else {
        MailboxRole::Other
    }
}


#[cfg(test)]
mod tests;

#[cfg(test)]
mod undo_mapping_tests;
