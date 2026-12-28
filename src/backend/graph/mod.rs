//! Microsoft Graph delegated mail access. Uses the existing synchronous HTTP
//! stack on the mail workers; no SDK, async runtime or listener is necessary.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{self, Read, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::DateTime;
use serde_json::{Value, json};
use url::Url;

use super::{
    BackendError, ErrorKind, InboxCheck, InboxCheckpoint, MailBackend, MailboxEdit,
    MailboxView, MoveUndo, NativeSendReceipt, RemoteAttachment, mailbox_sort_key,
};
use crate::{
    config::AccountConfig,
    mail::{MAX_BODY_MESSAGE_BYTES, MAX_RAW_MESSAGE_BYTES, compact_message_body, parse_body_compact},
    model::{CacheIdentity, Capabilities, FlagColor, Mailbox, MailboxRole, MessageBody,
        MessageFlags, MessageHeaders, MessageId, MessagePage, MessageSummary, OutgoingMessage},
    oauth::OAuthSettings,
};

const ORIGIN: &str = "https://graph.microsoft.com/v1.0";
const JSON_LIMIT: u64 = 16 * 1024 * 1024;
const MAX_FOLDERS: usize = 4096;
const MAX_FOLDER_PAGES: usize = 256;
const MAX_PAGE: usize = 100;
const MAX_PAGE_CURSORS: usize = 64;
const MAX_DELTA_WINDOWS: usize = 8;
const MAX_DELTA_PAGES: usize = 8;
const MAX_ATTACHMENTS: usize = 128;
const MAX_EXPORT_BYTES: u64 = 1024 * 1024 * 1024;
// Do not request body, bodyPreview or internetMessageHeaders for list rows.
const SUMMARY: &str = "id,conversationId,internetMessageId,subject,from,toRecipients,ccRecipients,bccRecipients,receivedDateTime,isRead,isDraft,hasAttachments,flag";
const FOLDER_FIELDS: &str = "id,displayName,parentFolderId,childFolderCount,totalItemCount,unreadItemCount";
const ROLES: [(&str, MailboxRole); 6] = [
    ("inbox", MailboxRole::Inbox),
    ("sentitems", MailboxRole::Sent),
    ("drafts", MailboxRole::Drafts),
    ("deleteditems", MailboxRole::Trash),
    ("archive", MailboxRole::Archive),
    ("junkemail", MailboxRole::Junk),
];

#[derive(Clone)]
struct Folder {
    id: String,
    parent: Option<String>,
    mailbox: Mailbox,
}

#[derive(Clone, PartialEq, Eq)]
struct PageCursor {
    folder: String,
    search: Option<String>,
    offset: usize,
    limit: usize,
    next: String,
}

struct DeltaWindow {
    folder: String,
    limit: usize,
    link: String,
    rows: HashMap<MessageId, MessageSummary>,
}

pub struct GraphBackend {
    oauth: OAuthSettings,
    agent: ureq::Agent,
    expected_address: String,
    expected_login: String,
    default_from: String,
    inbox_filter_supported: bool,
    account_id: Option<String>,
    // Shared only by this account's foreground and background worker.
    folders: Arc<Mutex<HashMap<String, Folder>>>,
    cursors: VecDeque<PageCursor>,
    delta: VecDeque<DeltaWindow>,
}

impl GraphBackend {
    pub fn new(account: &AccountConfig) -> Result<Self> {
        let email = account.email.as_deref().filter(|email| !email.is_empty())
            .ok_or_else(|| anyhow!("Microsoft Graph requires an account email"))?;
        ensure!(account.oauth.as_ref().is_some_and(|oauth| oauth.provider.eq_ignore_ascii_case("microsoft")),
            "Microsoft Graph requires Microsoft OAuth");
        ensure!(account.outgoing.as_deref().is_none_or(|outgoing| outgoing == "graph"),
            "Microsoft Graph accounts must use native Graph sending");
        let oauth = OAuthSettings::for_account(account)?
            .ok_or_else(|| anyhow!("Microsoft Graph OAuth settings missing"))?;
        Ok(Self {
            oauth,
            agent: ureq::Agent::new_with_config(ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(30)))
                .https_only(true)
                .max_redirects(0)
                .http_status_as_error(false)
                .build()),
            expected_address: email.to_owned(),
            expected_login: account.imap_username.as_deref().unwrap_or(email).to_owned(),
            default_from: crate::outgoing::sender_from_account(account),
            inbox_filter_supported: true,
            account_id: None,
            folders: Arc::default(),
            cursors: VecDeque::new(),
            delta: VecDeque::new(),
        })
    }

    pub(crate) fn fork(&self) -> Self {
        Self {
            oauth: self.oauth.clone(),
            agent: self.agent.clone(),
            expected_address: self.expected_address.clone(),
            expected_login: self.expected_login.clone(),
            default_from: self.default_from.clone(),
            inbox_filter_supported: self.inbox_filter_supported,
            account_id: None,
            folders: Arc::clone(&self.folders),
            cursors: VecDeque::new(),
            delta: VecDeque::new(),
        }
    }

    fn request(&self, method: &str, url: &str, body: Option<(&str, &[u8])>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        self.request_with_prefer(method, url, body, "IdType=\"ImmutableId\"")
    }

    fn request_with_prefer(&self, method: &str, url: &str, body: Option<(&str, &[u8])>,
        prefer: &str,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        approved_url(url)?;
        let token = self.oauth.access_token()?;
        let authorization = format!("Bearer {token}");
        let response = match method {
            "GET" => self.agent.get(url)
                .header("Authorization", authorization.as_str())
                .header("Prefer", prefer).call(),
            "DELETE" => self.agent.delete(url)
                .header("Authorization", authorization.as_str())
                .header("Prefer", "IdType=\"ImmutableId\"").call(),
            "POST" | "PATCH" => {
                let (content_type, bytes) = body.ok_or_else(|| anyhow!("missing Graph request body"))?;
                if method == "POST" {
                    self.agent.post(url).header("Authorization", authorization.as_str())
                        .header("Prefer", "IdType=\"ImmutableId\"")
                        .header("Content-Type", content_type).send(bytes)
                } else {
                    self.agent.patch(url).header("Authorization", authorization.as_str())
                        .header("Prefer", "IdType=\"ImmutableId\"")
                        .header("Content-Type", content_type).send(bytes)
                }
            }
            _ => bail!("unsupported Graph HTTP method"),
        }.map_err(|error| BackendError::transport("Microsoft Graph request", &error))?;
        let status = response.status().as_u16();
        if status == 401 {
            self.oauth.reject_access_token(&token);
        }
        if !response.status().is_success() {
            return Err(BackendError::http("Microsoft Graph", status).into());
        }
        Ok(response)
    }

    fn read_json(mut response: ureq::http::Response<ureq::Body>) -> Result<Value> {
        let bytes = response.body_mut().with_config().limit(JSON_LIMIT).read_to_vec()
            .map_err(|error| BackendError::transport("reading Graph JSON", &error))?;
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid Graph JSON response"))
    }

    fn get(&self, url: &str) -> Result<Value> {
        Self::read_json(self.request("GET", url, None)?)
    }

    fn write_json(&self, method: &str, url: &str, value: &Value) -> Result<ureq::http::Response<ureq::Body>> {
        let data = serde_json::to_vec(value)?;
        self.request(method, url, Some(("application/json", &data)))
    }

    fn batch(&self, requests: Vec<Value>) -> Result<HashMap<String, Value>> {
        ensure!(requests.len() <= 20, "Graph batch exceeds 20 requests");
        let result = Self::read_json(self.write_json("POST", &endpoint(&["$batch"]), &json!({"requests": requests}))?)?;
        let mut replies = HashMap::new();
        for reply in array(&result, "responses")? {
            let id = required_str(reply, "id")?.to_owned();
            ensure!(replies.insert(id, reply.clone()).is_none(), "duplicate Graph batch result");
        }
        Ok(replies)
    }

    fn role_ids(&self) -> Result<HashMap<String, MailboxRole>> {
        let requests = ROLES.iter().map(|(name, _)| json!({
            "id": name, "method": "GET", "url": format!("/me/mailFolders/{name}?$select=id")
        })).collect();
        let replies = self.batch(requests)?;
        let mut roles = HashMap::new();
        for (name, role) in ROLES {
            let response = replies.get(name).ok_or_else(|| invalid("missing Graph folder role response"))?;
            match response["status"].as_u64() {
                Some(200) => { roles.insert(required_str(&response["body"], "id")?.to_owned(), role); }
                Some(404) if role != MailboxRole::Inbox => {}
                Some(status) => return Err(BackendError::http("Graph folder role lookup", status as u16).into()),
                None => return Err(invalid("invalid Graph folder role response")),
            }
        }
        Ok(roles)
    }

    fn discover_folders(&mut self) -> Result<Vec<Mailbox>> {
        self.connect()?;
        let roles = self.role_ids()?;
        let mut pending = VecDeque::from([(None::<String>, String::new())]);
        let mut rows = Vec::new();
        let mut folders = HashMap::new();
        let mut ids = HashSet::new();
        let mut pages = 0;
        while let Some((parent, prefix)) = pending.pop_front() {
            let root = parent.as_deref().map_or_else(
                || endpoint(&["me", "mailFolders"]),
                |id| endpoint(&["me", "mailFolders", id, "childFolders"]));
            let mut page = Some(query(&root, &[("$select", FOLDER_FIELDS), ("$top", "100")])?);
            while let Some(url) = page.take() {
                pages += 1;
                ensure!(pages <= MAX_FOLDER_PAGES, "Graph folder listing exceeds page limit");
                let result = self.get(&url)?;
                for row in array(&result, "value")? {
                    let id = required_str(row, "id")?.to_owned();
                    ensure!(ids.insert(id.clone()) && ids.len() <= MAX_FOLDERS, "invalid or excessive Graph folder IDs");
                    let role = roles.get(&id).cloned().unwrap_or(MailboxRole::Other);
                    let leaf = if role == MailboxRole::Inbox { "INBOX".to_owned() }
                        else { escape_folder(required_str(row, "displayName")?) };
                    let mut name = if prefix.is_empty() { leaf } else { format!("{prefix}/{leaf}") };
                    // Exchange permits some display-name collisions. Keep the true Inbox canonical.
                    if role != MailboxRole::Inbox && (name.eq_ignore_ascii_case("INBOX") || folders.contains_key(&name)) {
                        let base = name.clone();
                        let mut n = 2;
                        loop {
                            name = format!("{base} ({n})");
                            if !folders.contains_key(&name) { break; }
                            n += 1;
                        }
                    }
                    ensure!(!folders.contains_key(&name), "duplicate Graph folder name");
                    let (total, unread) = counts(row)?;
                    let mailbox = Mailbox { name: name.clone(), role, total, unread, counts_known: true };
                    if row["childFolderCount"].as_u64().unwrap_or(0) > 0 {
                        pending.push_back((Some(id.clone()), name.clone()));
                    }
                    folders.insert(name, Folder { id, parent: parent.clone(), mailbox: mailbox.clone() });
                    rows.push(mailbox);
                }
                page = next_link(&result)?;
            }
        }
        ensure!(folders.get("INBOX").is_some_and(|folder| folder.mailbox.role == MailboxRole::Inbox),
            "Graph did not return the Inbox");
        *self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = folders;
        rows.sort_by_key(|folder| mailbox_sort_key(&folder.name, &folder.role));
        Ok(rows)
    }

    fn folder(&mut self, name: &str) -> Result<Folder> {
        self.connect()?;
        let key = if name.eq_ignore_ascii_case("INBOX") { "INBOX" } else { name };
        if let Some(folder) = self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).cloned() {
            return Ok(folder);
        }
        self.discover_folders()?;
        self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).cloned()
            .ok_or_else(|| anyhow!("Graph mailbox no longer exists"))
    }

    fn page(&mut self, name: &str, search: Option<&str>, offset: usize, limit: usize) -> Result<MessagePage> {
        let folder = self.folder(name)?;
        let limit = limit.clamp(1, MAX_PAGE);
        let page_size = limit.to_string();
        let root = endpoint(&["me", "mailFolders", &folder.id, "messages"]);
        let mut params = vec![("$select", SUMMARY), ("$top", page_size.as_str())];
        let term;
        if let Some(text) = search {
            term = search_term(text)?;
            params.push(("$search", term.as_str()));
        } else {
            params.push(("$orderby", "receivedDateTime desc"));
        }
        let first = query(&root, &params)?;
        let mut url = first;
        let mut at = 0;
        if offset > 0 {
            // Do not invent $skip from the number of returned messages:
            // the service's opaque cursor can count non-message items too.
            if let Some(cursor) = self.cursors.iter().find(|cursor|
                cursor.folder == folder.id && cursor.search.as_deref() == search &&
                cursor.offset == offset && cursor.limit == limit) {
                url.clone_from(&cursor.next);
                at = offset;
            }
        } else {
            self.cursors.retain(|cursor| cursor.folder != folder.id || cursor.search.as_deref() != search);
        }
        for _ in 0..MAX_FOLDER_PAGES {
            let result = self.get(&url)?;
            let rows = array(&result, "value")?;
            let next = next_link(&result)?;
            ensure!(rows.len() <= limit, "Graph returned more rows than requested");
            let end = at.checked_add(rows.len()).ok_or_else(|| invalid("Graph pagination overflow"))?;
            if at == offset {
                let messages = rows.iter().map(summary).collect::<Result<Vec<_>>>()?;
                ensure!(!messages.is_empty() || next.is_none(), "Graph returned an empty continuation page");
                if let Some(next) = &next {
                    if search.is_none() && offset == 0
                        && let Some(current) = self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(&folder.mailbox.name)
                        && current.id == folder.id {
                        current.mailbox.total = current.mailbox.total.max(end.saturating_add(1));
                    }
                    self.cursors.retain(|cursor| !(cursor.folder == folder.id &&
                        cursor.search.as_deref() == search && cursor.offset == end && cursor.limit == limit));
                    if self.cursors.len() >= MAX_PAGE_CURSORS { self.cursors.pop_front(); }
                    self.cursors.push_back(PageCursor { folder: folder.id, search: search.map(str::to_owned),
                        offset: end, limit, next: next.clone() });
                }
                return Ok(MessagePage { messages, offset, next_offset: end, has_more: next.is_some() });
            }
            ensure!(end <= offset, "Graph mailbox changed; refresh from the first page");
            at = end;
            if let Some(next) = next { url = next; } else { break; }
        }
        bail!("Graph pagination cursor expired; refresh from the first page")
    }

    // Delta is worthwhile only for a complete, bounded folder. Large folders
    // always use the ordinary paginated view instead of scanning their history.
    fn delta_window(&mut self, folder: &Folder, limit: usize) -> Result<Option<MessagePage>> {
        let limit = limit.clamp(1, MAX_PAGE);
        if folder.mailbox.total > limit {
            self.delta.retain(|window| window.folder != folder.id);
            return Ok(None);
        }
        let cached = self.delta.iter().position(|window| window.folder == folder.id && window.limit == limit)
            .and_then(|index| self.delta.remove(index));
        let (mut url, mut rows) = if let Some(window) = cached {
            (window.link, window.rows)
        } else {
            let root = endpoint(&["me", "mailFolders", &folder.id, "messages", "delta"]);
            (query(&root, &[("$select", SUMMARY), ("$top", &limit.to_string())])?, HashMap::new())
        };
        let mut changed = HashSet::new();
        for _ in 0..MAX_DELTA_PAGES {
            let value = self.get(&url)?;
            if !apply_delta(&mut rows, &mut changed, array(&value, "value")?, limit)? {
                return Ok(None);
            }
            if let Some(next) = next_link(&value)? {
                url = next;
                continue;
            }
            let link = required_str(&value, "@odata.deltaLink")?;
            approved_url(link)?;
            let mut messages = rows.values().cloned().collect::<Vec<_>>();
            messages.sort_unstable_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| a.id.cmp(&b.id)));
            let next_offset = messages.len();
            if self.delta.len() >= MAX_DELTA_WINDOWS { self.delta.pop_front(); }
            self.delta.push_back(DeltaWindow { folder: folder.id.clone(), limit, link: link.to_owned(), rows });
            return Ok(Some(MessagePage { messages, offset: 0, next_offset, has_more: false }));
        }
        Ok(None)
    }

    fn message_url(&mut self, mailbox: &str, id: &MessageId) -> Result<String> {
        let folder = self.folder(mailbox)?;
        Ok(endpoint(&["me", "mailFolders", &folder.id, "messages", graph_id(id)?]))
    }

    fn raw_response(&mut self, mailbox: &str, id: &MessageId) -> Result<ureq::http::Response<ureq::Body>> {
        let url = self.message_url(mailbox, id)?;
        self.request("GET", &format!("{url}/$value"), None)
    }

    fn raw(&mut self, mailbox: &str, id: &MessageId, limit: usize) -> Result<Vec<u8>> {
        self.raw_response(mailbox, id)?.body_mut().with_config().limit(limit as u64).read_to_vec()
            .map_err(|error| BackendError::transport("reading Graph MIME", &error).into())
    }

    fn membership(&self, id: &MessageId, folder: &str) -> Result<()> {
        let value = self.get(&query(&endpoint(&["me", "messages", graph_id(id)?]), &[("$select", "id,parentFolderId")])?)?;
        ensure!(value["id"].as_str() == Some(graph_id(id)?)
            && value["parentFolderId"].as_str() == Some(folder), "Graph message moved; refresh first");
        Ok(())
    }

    fn validate_memberships(&self, source: &str, ids: &[MessageId]) -> Result<()> {
        ensure!(!ids.is_empty() && ids.iter().collect::<HashSet<_>>().len() == ids.len(),
            "invalid or duplicate Graph selection");
        if ids.len() == 1 {
            return self.membership(&ids[0], source);
        }
        // Check every selected identity before changing any of them, without
        // paying one HTTP round trip per message.
        for chunk in ids.chunks(20) {
            let requests = chunk.iter().enumerate().map(|(index, id)| {
                let url = query(&endpoint(&["me", "messages", graph_id(id)?]),
                    &[("$select", "id,parentFolderId")])?;
                Ok(json!({"id": index.to_string(), "method": "GET",
                    "url": url.strip_prefix(ORIGIN).ok_or_else(|| invalid("invalid Graph batch path"))?,
                    "headers": {"Prefer": "IdType=\"ImmutableId\""}}))
            }).collect::<Result<Vec<_>>>()?;
            let responses = self.batch(requests)?;
            for (index, id) in chunk.iter().enumerate() {
                let response = responses.get(&index.to_string()).context("missing Graph membership response")?;
                ensure!(response["status"].as_u64() == Some(200)
                    && response["body"]["id"].as_str() == Some(graph_id(id)?)
                    && response["body"]["parentFolderId"].as_str() == Some(source),
                    "Graph selection changed or membership unavailable; refresh first");
            }
        }
        Ok(())
    }

    fn move_id(&self, source: &str, destination: &str, id: &MessageId) -> Result<()> {
        // Graph documents the folder-scoped move endpoint. It provides a
        // source-membership guard on the write itself, avoiding a redundant
        // GET and a time-of-check/time-of-use gap.
        let url = endpoint(&["me", "mailFolders", source, "messages", graph_id(id)?, "move"]);
        let result = Self::read_json(self.write_json("POST", &url, &json!({"destinationId": destination}))?)?;
        ensure!(result["id"].as_str() == Some(graph_id(id)?) && result["parentFolderId"].as_str() == Some(destination),
            "Graph move could not be verified; refresh before retrying");
        Ok(())
    }

    fn move_ids(&self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        // Validate the entire selection before the first irreversible mutation.
        if ids.len() > 1 {
            self.validate_memberships(source, ids)?;
        }
        for (index, id) in ids.iter().enumerate() {
            if let Err(error) = self.move_id(source, destination, id) {
                if index == 0 { return Err(error); }
                return Err(BackendError::new(ErrorKind::PartialMutation,
                    format!("Graph moved {index} messages; remaining result uncertain; refresh before retrying")).into());
            }
        }
        Ok(())
    }

    fn folder_destination(&mut self, name: &str) -> Result<(Option<String>, String)> {
        let (parent, leaf) = name.rsplit_once('/').map_or((None, name), |(parent, leaf)| (Some(parent), leaf));
        let leaf = unescape_folder(leaf);
        ensure!(!leaf.trim().is_empty() && !leaf.chars().any(char::is_control), "invalid Graph mailbox name");
        let parent = parent.map(|name| self.folder(name).map(|folder| folder.id)).transpose()?;
        Ok((parent, leaf))
    }
}

/// A provider's HTML projection is never used as proof of a signature.
fn projected_body(value: &Value) -> Option<(Option<String>, Option<String>)> {
    let headers = value["internetMessageHeaders"].as_array()?;
    let root = headers.iter().find(|header| header["name"].as_str()
        .is_some_and(|name| name.eq_ignore_ascii_case("Content-Type")))?;
    let content_type = root["value"].as_str()?.to_ascii_lowercase();
    let media_type = content_type.split(';').next()?.trim();
    if !matches!(media_type, "text/plain" | "text/html" | "multipart/alternative"
        | "multipart/mixed" | "multipart/related") {
        return None;
    }
    let body = &value["body"];
    let content = body["content"].as_str()?;
    if content.contains("-----BEGIN PGP") || content_type.contains("application/pgp")
        || content_type.contains("application/pkcs7") {
        return None;
    }
    match body["contentType"].as_str()? {
        kind if kind.eq_ignore_ascii_case("text") => Some((Some(content.to_owned()), None)),
        kind if kind.eq_ignore_ascii_case("html") && media_type == "text/plain" =>
            Some((Some(mail_parser::html_to_text(content)), None)),
        kind if kind.eq_ignore_ascii_case("html") => Some((None, Some(content.to_owned()))),
        _ => None,
    }
}

impl MailBackend for GraphBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities { folders: true, flags: true, move_messages: true, delete_messages: true,
            server_search: true, server_sort: false, server_thread: false, max_delayed_send: 0 }
    }

    fn connect(&mut self) -> Result<()> {
        if self.account_id.is_some() { return Ok(()); }
        let profile = self.get(&query(&endpoint(&["me"]), &[("$select", "id,mail,userPrincipalName")])?)?;
        ensure!(["mail", "userPrincipalName"].iter().any(|key| profile[*key].as_str().is_some_and(|address|
            address.eq_ignore_ascii_case(&self.expected_address) || address.eq_ignore_ascii_case(&self.expected_login))),
            "Microsoft signed in to a different mailbox; check the account email or login");
        self.account_id = Some(required_str(&profile, "id")?.to_owned());
        Ok(())
    }

    fn list_mailboxes(&mut self) -> Result<Vec<Mailbox>> { self.discover_folders() }

    fn mailbox_status(&mut self, name: &str) -> Result<(usize, usize)> {
        let folder = self.folder(name)?;
        let (total, unread) = counts(&self.get(&query(&endpoint(&["me", "mailFolders", &folder.id]),
            &[("$select", "totalItemCount,unreadItemCount")])?)?)?;
        if let Some(current) = self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(&folder.mailbox.name)
            && current.id == folder.id {
            current.mailbox.total = total;
            current.mailbox.unread = unread;
        }
        Ok((total, unread))
    }

    fn inbox_status(&mut self, name: &str, previous: Option<&InboxCheckpoint>) -> Result<((usize, usize), InboxCheck)> {
        let folder = self.folder(name)?;
        let status_url = query(&endpoint(&["me", "mailFolders", &folder.id]),
            &[("$select", "totalItemCount,unreadItemCount")])?;
        let recent_filter = if self.inbox_filter_supported {
            inbox_watermark_filter(previous, self.account_id.as_deref().unwrap_or_default(), &folder.id)
        } else { None };
        let mut params = vec![("$select", "id,receivedDateTime"), ("$orderby", "receivedDateTime desc"), ("$top", "100")];
        if let Some(filter) = recent_filter.as_deref() {
            params.push(("$filter", filter));
        }
        let recent_url = query(&endpoint(&["me", "mailFolders", &folder.id, "messages"]), &params)?;
        let path = |url: &str| url.strip_prefix(ORIGIN).map(str::to_owned)
            .ok_or_else(|| invalid("invalid Graph batch path"));
        let replies = self.batch(vec![
            json!({"id": "counts", "method": "GET", "url": path(&status_url)?}),
            json!({"id": "recent", "method": "GET", "url": path(&recent_url)?,
                "headers": {"Prefer": "IdType=\"ImmutableId\""}}),
        ])?;
        let result = |key: &str| -> Result<&Value> {
            let reply = replies.get(key).ok_or_else(|| invalid("missing Graph inbox batch response"))?;
            match reply["status"].as_u64() {
                Some(200) => Ok(&reply["body"]),
                Some(status) => Err(BackendError::http("Graph inbox check", status as u16).into()),
                None => Err(invalid("invalid Graph inbox batch response")),
            }
        };
        let status = counts(result("counts")?)?;
        if let Some(current) = self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(&folder.mailbox.name)
            && current.id == folder.id {
            current.mailbox.total = status.0;
            current.mailbox.unread = status.1;
        }
        // A bounded recent watermark: changes to seen flags and deletions cannot
        // look like arrivals. Equal timestamps are compared by immutable ID.
        let fallback;
        let rows = if recent_filter.is_some() && replies.get("recent")
            .is_some_and(|reply| reply["status"].as_u64() == Some(400))
        {
            // Some Exchange deployments may reject the filter/order pairing.
            // Fall back once on a definite query rejection, not on throttling
            // or ambiguous transport failures.
            self.inbox_filter_supported = false;
            params.pop();
            fallback = self.get(&query(&endpoint(&["me", "mailFolders", &folder.id, "messages"]), &params)?)?;
            array(&fallback, "value")?
        } else {
            array(result("recent")?, "value")?
        };
        let checkpoint = graph_inbox_checkpoint(self.account_id.as_deref().unwrap_or_default(),
            &folder.id, rows, previous)?;
        Ok((status, checkpoint))
    }

    fn mailbox_cache_identity(&self, name: &str) -> Option<CacheIdentity> {
        let folders = self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = if name.eq_ignore_ascii_case("INBOX") { "INBOX" } else { name };
        Some(CacheIdentity::Graph { account_id: self.account_id.clone()?, mailbox_id: folders.get(key)?.id.clone() })
    }

    fn open_mailbox(&mut self, name: &str, offset: usize, limit: usize) -> Result<MessagePage> {
        if offset == 0 {
            let folder = self.folder(name)?;
            if let Some(page) = self.delta_window(&folder, limit).unwrap_or(None) {
                self.cursors.retain(|cursor| cursor.folder != folder.id || cursor.search.is_some());
                return Ok(page);
            }
        }
        self.page(name, None, offset, limit)
    }

    fn query_mailbox(&mut self, name: &str, view: &MailboxView, offset: usize, limit: usize) -> Result<MessagePage> {
        match view {
            MailboxView::Search(text) => self.page(name, Some(text), offset, limit),
            _ => bail!("Graph conversation grouping uses the local message cache"),
        }
    }

    fn list_native_attachments(&mut self, mailbox: &str, id: &MessageId) -> Result<Option<Vec<RemoteAttachment>>> {
        let url = self.message_url(mailbox, id)?;
        let identity = self.mailbox_cache_identity(mailbox).ok_or_else(|| invalid("missing Graph folder identity"))?;
        let mut next = Some(query(&format!("{url}/attachments"),
            &[("$select", "id,name,contentType,size,isInline"), ("$top", "100")])?);
        let mut files = Vec::new();
        for _ in 0..MAX_DELTA_PAGES {
            let Some(url) = next.take() else { return Ok(Some(files)); };
            let result = self.get(&url)?;
            for row in array(&result, "value")? {
                // Embedded messages, links and cryptographic MIME parts must
                // use the original MIME parser rather than a lossy projection.
                if row["@odata.type"].as_str() != Some("#microsoft.graph.fileAttachment") {
                    return Ok(None);
                }
                let content_type = required_str(row, "contentType")?.to_owned();
                if matches!(content_type.to_ascii_lowercase().split(';').next().unwrap_or_default().trim(),
                    "application/pgp-encrypted" | "application/pgp-signature" |
                    "application/pkcs7-mime" | "application/pkcs7-signature" |
                    "application/x-pkcs7-mime" | "application/x-pkcs7-signature") {
                    return Ok(None);
                }
                let size = row["size"].as_u64().and_then(|size| usize::try_from(size).ok())
                    .ok_or_else(|| invalid("invalid Graph attachment size"))?;
                let blob_id = serde_json::to_string(&(id.0.as_str(), required_str(row, "id")?))?;
                files.push(RemoteAttachment { identity: identity.clone(), blob_id,
                    filename: required_str(row, "name")?.to_owned(), content_type, size });
                if files.len() > MAX_ATTACHMENTS { return Ok(None); }
            }
            next = next_link(&result)?;
            if next.is_none() { return Ok(Some(files)); }
        }
        Ok(None)
    }

    fn download_native_attachment_into(&mut self, mailbox: &str, attachment: &RemoteAttachment,
        writer: &mut dyn Write) -> Result<()> {
        self.validate_flag_identity(mailbox, &attachment.identity)?;
        let (message, file): (String, String) = serde_json::from_str(&attachment.blob_id)
            .map_err(|_| invalid("invalid Graph attachment identity"))?;
        let folder = self.folder(mailbox)?;
        let message = MessageId(message);
        ensure!(!file.is_empty() && !file.chars().any(char::is_control), "invalid Graph attachment ID");
        ensure!(attachment.size as u64 <= MAX_EXPORT_BYTES, "Graph attachment exceeds size limit");
        let url = endpoint(&["me", "mailFolders", &folder.id, "messages", graph_id(&message)?, "attachments", &file, "$value"]);
        let mut response = self.request("GET", &url, None)?;
        // Graph's metadata size is not necessarily the raw $value byte count.
        // HTTP framing, not that estimate, establishes response completeness.
        let expected = response.headers().get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|_| response.headers().get("content-encoding")
                .is_none_or(|encoding| encoding == "identity"));
        ensure!(expected.is_none_or(|size| size <= MAX_EXPORT_BYTES), "Graph attachment exceeds size limit");
        let written = io::copy(&mut response.body_mut().as_reader().take(MAX_EXPORT_BYTES + 1), writer)?;
        ensure!(written <= MAX_EXPORT_BYTES, "Graph attachment exceeds size limit");
        ensure!(expected.is_none_or(|size| written == size), "incomplete Graph attachment response");
        Ok(())
    }

    fn fetch_body(&mut self, mailbox: &str, id: &MessageId) -> Result<MessageBody> {
        // Fetch only textual content and headers. The raw MIME may include
        // megabytes of base64 attachments unrelated to the displayed body.
        let url = query(&self.message_url(mailbox, id)?,
            &[("$select", "body,internetMessageHeaders,hasAttachments")])?;
        let value = Self::read_json(self.request_with_prefer("GET", &url, None,
            "IdType=\"ImmutableId\", outlook.body-content-type=\"html\", outlook.allow-unsafe-html")?)?;
        if let Some((plain, html)) = projected_body(&value) {
            ensure!(plain.as_ref().is_none_or(|body| body.len() <= MAX_BODY_MESSAGE_BYTES),
                "Graph text body exceeds the reader limit; export the raw message instead");
            let needs_attachments = value["hasAttachments"].as_bool().unwrap_or(true)
                || html.as_deref().is_some_and(|html| html.to_ascii_lowercase().contains("cid:"));
            let files = if needs_attachments {
                self.list_native_attachments(mailbox, id)?
            } else {
                Some(Vec::new())
            };
            if let Some(files) = files {
                return compact_message_body(id.clone(), plain, html,
                    files.into_iter().map(|file| file.filename).collect());
            }
        }
        // Signed/encrypted, unknown and embedded-message MIME still uses the
        // existing exact parser and signature/decryption path.
        parse_body_compact(id.clone(), &self.raw(mailbox, id, MAX_BODY_MESSAGE_BYTES)?)
    }

    fn fetch_raw(&mut self, mailbox: &str, id: &MessageId) -> Result<Vec<u8>> {
        self.raw(mailbox, id, MAX_RAW_MESSAGE_BYTES)
    }

    fn fetch_autocrypt_headers(&mut self, mailbox: &str, id: &MessageId) -> Result<Option<String>> {
        let url = query(&self.message_url(mailbox, id)?, &[("$select", "id,internetMessageHeaders")])?;
        let value = self.get(&url)?;
        ensure!(value["id"].as_str() == Some(graph_id(id)?), "Graph header identity mismatch");
        Ok(autocrypt_observation(&value))
    }

    fn notification_preview(&mut self, mailbox: &str, id: &MessageId)
        -> Option<Result<(String, String, String)>> {
        Some((|| {
            let url = query(&self.message_url(mailbox, id)?, &[("$select", "id,from,subject,bodyPreview")])?;
            let value = self.get(&url)?;
            ensure!(value["id"].as_str() == Some(graph_id(id)?), "Graph notification identity mismatch");
            let from = &value["from"]["emailAddress"];
            let sender = from["name"].as_str().filter(|name| !name.is_empty())
                .or_else(|| from["address"].as_str()).unwrap_or_default();
            Ok((sender.chars().filter(|c| !c.is_control()).take(200).collect(),
                value["subject"].as_str().unwrap_or_default().chars()
                    .filter(|c| !c.is_control()).take(400).collect(),
                value["bodyPreview"].as_str().unwrap_or_default().chars()
                    .filter(|c| !c.is_control()).take(400).collect()))
        })())
    }

    fn export_raw_into(&mut self, mailbox: &str, id: &MessageId, writer: &mut dyn Write) -> Result<()> {
        let mut response = self.raw_response(mailbox, id)?;
        let written = io::copy(&mut response.body_mut().as_reader().take(MAX_EXPORT_BYTES + 1), writer)?;
        ensure!(written <= MAX_EXPORT_BYTES, "Graph MIME export exceeds size limit");
        Ok(())
    }

    fn set_seen(&mut self, mailbox: &str, id: &MessageId, seen: bool) -> Result<()> {
        let url = self.message_url(mailbox, id)?;
        self.write_json("PATCH", &url, &json!({"isRead": seen}))?;
        Ok(())
    }

    fn set_seen_batch(&mut self, mailbox: &str, ids: &[MessageId], seen: bool) -> Option<Result<Vec<bool>>> {
        Some((|| {
            let folder = self.folder(mailbox)?;
            let mut confirmed = Vec::with_capacity(ids.len());
            for batch in ids.chunks(20) {
                let requests = batch.iter().enumerate().map(|(index, id)| {
                    let url = endpoint(&["me", "mailFolders", &folder.id, "messages", graph_id(id)?]);
                    Ok(json!({"id": index.to_string(), "method": "PATCH",
                        "url": url.strip_prefix(ORIGIN).ok_or_else(|| invalid("invalid Graph batch path"))?,
                        "headers": {"Content-Type": "application/json", "Prefer": "IdType=\"ImmutableId\""},
                        "body": {"isRead": seen}}))
                }).collect::<Result<Vec<_>>>()?;
                let replies = self.batch(requests)?;
                confirmed.extend((0..batch.len()).map(|index| replies.get(&index.to_string())
                    .and_then(|reply| reply["status"].as_u64()).is_some_and(|status| (200..300).contains(&status))));
            }
            Ok(confirmed)
        })())
    }

    fn validate_flag_identity(&mut self, mailbox: &str, identity: &CacheIdentity) -> Result<()> {
        self.folder(mailbox)?;
        ensure!(self.mailbox_cache_identity(mailbox).is_some_and(|actual| actual.same_generation(identity)),
            "Graph folder identity changed");
        Ok(())
    }

    fn set_flag_color(&mut self, mailbox: &str, id: &MessageId, color: Option<FlagColor>) -> Result<()> {
        ensure!(matches!(color, None | Some(FlagColor::Red)), "Outlook supports a red follow-up flag, not RFC 9979 colors");
        let url = self.message_url(mailbox, id)?;
        self.write_json("PATCH", &url, &json!({"flag": {"flagStatus": if color.is_some() { "flagged" } else { "notFlagged" }}}))?;
        Ok(())
    }

    fn delete(&mut self, mailbox: &str, id: &MessageId) -> Result<()> {
        let folder = self.folder(mailbox)?;
        self.membership(id, &folder.id)?;
        let url = endpoint(&["me", "messages", graph_id(id)?, "permanentDelete"]);
        self.request("POST", &url, Some(("application/json", b"")))?;
        Ok(())
    }

    fn move_to(&mut self, source: &str, destination: &str, id: &MessageId) -> Result<()> {
        let source = self.folder(source)?;
        let destination = self.folder(destination)?;
        ensure!(source.id != destination.id, "choose a different mailbox");
        self.move_id(&source.id, &destination.id, id)
    }

    fn move_many(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<()> {
        let a = self.folder(source)?;
        let b = self.folder(destination)?;
        ensure!(a.id != b.id, "choose a different mailbox");
        self.move_ids(&a.id, &b.id, ids)
    }

    fn report_spam_with_undo(&mut self, source: &str, destination: &str, ids: &[MessageId],
        junk: bool) -> Result<Option<MoveUndo>> {
        let a = self.folder(source)?;
        let b = self.folder(destination)?;
        ensure!(a.id != b.id && if junk {
            a.mailbox.role != MailboxRole::Junk && b.mailbox.role == MailboxRole::Junk
        } else {
            a.mailbox.role == MailboxRole::Junk && b.mailbox.role == MailboxRole::Inbox
        }, "Graph junk folder changed; refresh before reporting");
        self.validate_memberships(&a.id, ids)?;
        for (index, id) in ids.iter().enumerate() {
            let result = (|| -> Result<()> {
                let url = endpoint(&["me", "messages", graph_id(id)?, "reportMessage"]);
                let response = self.write_json("POST", &url, &spam_report(junk))?;
                ensure!(response.status().as_u16() == 200, "Graph report acknowledgement unexpected");
                // The report is acknowledged. Leave placement to the ordinary
                // folder-scoped move rather than requiring the report's
                // response body to contain an immutable ID and destination.
                // Never retry the report if a subsequent move fails.
                drop(response);
                match self.move_id(&a.id, &b.id, id) {
                    Ok(()) => Ok(()),
                    Err(_) if self.membership(id, &b.id).is_ok() => Ok(()),
                    Err(error) => Err(BackendError::new(ErrorKind::PartialMutation,
                        format!("Graph spam feedback accepted; move unconfirmed: {error:#}")).into()),
                }
            })();
            if let Err(error) = result {
                if index == 0 { return Err(error); }
                return Err(BackendError::new(ErrorKind::PartialMutation,
                    format!("Graph reported {index} messages; remaining result uncertain; refresh before retrying")).into());
            }
        }
        Ok(Some(MoveUndo::Graph { account_id: self.account_id.clone().ok_or_else(|| invalid("missing Graph account identity"))?,
            source: source.to_owned(), destination: destination.to_owned(), source_id: a.id,
            destination_id: b.id, messages: ids.to_vec() }))
    }

    fn archive_many_with_undo(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<Option<MoveUndo>> {
        self.move_many_with_undo(source, destination, ids)
    }

    fn move_many_with_undo(&mut self, source: &str, destination: &str, ids: &[MessageId]) -> Result<Option<MoveUndo>> {
        let a = self.folder(source)?;
        let b = self.folder(destination)?;
        ensure!(a.id != b.id, "choose a different mailbox");
        self.move_ids(&a.id, &b.id, ids)?;
        Ok(Some(MoveUndo::Graph { account_id: self.account_id.clone().ok_or_else(|| invalid("missing Graph account identity"))?,
            source: source.to_owned(), destination: destination.to_owned(), source_id: a.id,
            destination_id: b.id, messages: ids.to_vec() }))
    }

    fn undo_move(&mut self, receipt: &MoveUndo) -> Result<Option<MoveUndo>> {
        let MoveUndo::Graph { account_id, source, destination, source_id, destination_id, messages } = receipt
            else { bail!("not a Graph move receipt"); };
        let a = self.folder(source)?;
        let b = self.folder(destination)?;
        ensure!(self.account_id.as_ref() == Some(account_id) && &a.id == source_id && &b.id == destination_id,
            "Graph account or mailbox changed; cannot undo safely");
        self.move_ids(destination_id, source_id, messages)?;
        Ok(Some(MoveUndo::Graph { account_id: account_id.clone(), source: destination.clone(),
            destination: source.clone(), source_id: destination_id.clone(), destination_id: source_id.clone(),
            messages: messages.clone() }))
    }

    fn edit_mailbox(&mut self, edit: &MailboxEdit) -> Result<()> {
        match edit {
            MailboxEdit::Create(name) => {
                let (parent, leaf) = self.folder_destination(name)?;
                let url = parent.as_deref().map_or_else(|| endpoint(&["me", "mailFolders"]),
                    |parent| endpoint(&["me", "mailFolders", parent, "childFolders"]));
                self.write_json("POST", &url, &json!({"displayName": leaf}))?;
            }
            MailboxEdit::Rename { old, new } => {
                let folder = self.folder(old)?;
                ensure!(folder.mailbox.role == MailboxRole::Other, "cannot rename a Graph system mailbox");
                let (parent, leaf) = self.folder_destination(new)?;
                ensure!(folder.parent == parent, "renaming cannot move a Graph mailbox to a different parent");
                self.write_json("PATCH", &endpoint(&["me", "mailFolders", &folder.id]), &json!({"displayName": leaf}))?;
            }
            MailboxEdit::Delete(name) => {
                let folder = self.folder(name)?;
                ensure!(folder.mailbox.role == MailboxRole::Other, "cannot delete a Graph system mailbox");
                self.request("DELETE", &endpoint(&["me", "mailFolders", &folder.id]), None)?;
            }
        }
        self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        self.cursors.clear();
        self.delta.clear();
        Ok(())
    }

    fn append_draft(&mut self, mailbox: &str, raw: &[u8]) -> Result<()> {
        let folder = self.folder(mailbox)?;
        ensure!(folder.mailbox.role == MailboxRole::Drafts, "Graph can only append MIME drafts to Drafts");
        let encoded = STANDARD.encode(raw);
        self.request("POST", &endpoint(&["me", "mailFolders", &folder.id, "messages"]),
            Some(("text/plain", encoded.as_bytes())))?;
        Ok(())
    }

    fn check_delayed(&mut self, _submission: &str, cancel: bool) -> Result<bool> {
        if cancel {
            bail!("Graph cannot confirm cancellation; inspect Outlook before retrying");
        }
        // An old experimental receipt must never become a local send.
        Err(BackendError::new(ErrorKind::StaleState,
            "Graph has no verified server scheduling; inspect Outlook before retrying").into())
    }

    fn native_submission_label(&self) -> &'static str { "Graph" }

    fn submit_message(&mut self, message: &OutgoingMessage, sent_mailbox: Option<&str>,
        copy_to: Option<&[String]>) -> Result<Option<NativeSendReceipt>> {
        self.connect()?;
        // MIME sendMail automatically files Sent Items. Unlike JSON sendMail
        // there is no documented saveToSentItems switch for a MIME request.
        ensure!(copy_to.is_none_or(|targets| targets.len() == 1 && sent_mailbox == Some(targets[0].as_str())),
            "Graph MIME sending automatically saves to Sent Items; use copy_to = \"auto\"");
        let raw = crate::outgoing::prepare_graph_wire(message, &self.default_from)?;
        let encoded = STANDARD.encode(raw);
        self.request("POST", &endpoint(&["me", "sendMail"]), Some(("text/plain", encoded.as_bytes())))?;
        // 202 acknowledges submission, not final delivery.
        let sent = sent_mailbox.map(str::to_owned);
        Ok(Some(NativeSendReceipt { sent_mailbox: sent.clone(),
            affected_mailboxes: sent.into_iter().collect(), sent_copy_saved: true, sent_copy_warning: None }))
    }
}

fn autocrypt_observation(value: &Value) -> Option<String> {
    // Graph exposes these separately from its reconstructed MIME. Keep the
    // original fields and duplicate count, never invent a From or Date.
    let headers = value["internetMessageHeaders"].as_array()?;
    let mut raw = String::new();
    for item in headers {
        let name = item["name"].as_str()?.to_ascii_lowercase();
        if !matches!(name.as_str(), "from" | "date" | "content-type" | "autocrypt") {
            continue;
        }
        let value = item["value"].as_str()?;
        if value.contains('\0') || raw.len().saturating_add(value.len()) > 32 * 1024 {
            return None;
        }
        let mut lines = value.trim_end_matches(['\r', '\n']).lines();
        raw.push_str(&name);
        raw.push_str(": ");
        let first = lines.next()?;
        if first.contains('\r') { return None; }
        raw.push_str(first);
        raw.push_str("\r\n");
        for line in lines {
            // Do not interpret embedded/injected header lines as fields.
            if !line.starts_with([' ', '\t']) || line.contains('\r') {
                return None;
            }
            raw.push_str(line);
            raw.push_str("\r\n");
        }
    }
    raw.push_str("\r\n");
    crate::openpgp::autocrypt::header_observation(raw.as_bytes())
}

fn spam_report(junk: bool) -> Value {
    json!({"IsMessageMoveRequested": false, "ReportAction": if junk { "junk" } else { "notJunk" }})
}

fn invalid(message: &str) -> anyhow::Error {
    BackendError::new(ErrorKind::InvalidResponse, message).into()
}

fn endpoint(segments: &[&str]) -> String {
    let mut url = Url::parse(ORIGIN).expect("fixed Graph origin");
    url.path_segments_mut().expect("Graph URL has a path").extend(segments);
    url.to_string()
}

fn approved_url(value: &str) -> Result<()> {
    ensure!(value.len() <= 32 * 1024, "Graph continuation URL is too large");
    let url = Url::parse(value).map_err(|_| invalid("invalid Graph continuation URL"))?;
    ensure!(url.scheme() == "https" && url.host_str() == Some("graph.microsoft.com")
        && url.port_or_known_default() == Some(443) && url.username().is_empty()
        && url.password().is_none() && url.fragment().is_none()
        && url.path().starts_with("/v1.0/"), "untrusted Graph endpoint; credentials not sent");
    Ok(())
}

fn query(root: &str, pairs: &[(&str, &str)]) -> Result<String> {
    let mut url = Url::parse(root).map_err(|_| invalid("invalid Graph URL"))?;
    url.query_pairs_mut().extend_pairs(pairs.iter().copied());
    Ok(url.to_string())
}

fn next_link(value: &Value) -> Result<Option<String>> {
    match value.get("@odata.nextLink") {
        None | Some(Value::Null) => Ok(None),
        Some(link) => {
            let link = link.as_str().ok_or_else(|| invalid("invalid Graph continuation"))?;
            approved_url(link)?;
            Ok(Some(link.to_owned()))
        }
    }
}

fn required_str<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key].as_str().filter(|value| !value.is_empty()).ok_or_else(|| invalid("missing Graph string field"))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    value[key].as_array().map(Vec::as_slice).ok_or_else(|| invalid("missing Graph collection"))
}

fn counts(value: &Value) -> Result<(usize, usize)> {
    let count = |field: &str| value[field].as_u64().and_then(|count| usize::try_from(count).ok())
        .ok_or_else(|| invalid("invalid Graph folder count"));
    Ok((count("totalItemCount")?, count("unreadItemCount")?))
}

fn escape_folder(value: &str) -> String { value.replace('%', "%25").replace('/', "%2F") }

fn unescape_folder(value: &str) -> String {
    // Only reverse our two path escapes; other percent sequences remain text.
    value.replace("%2F", "/").replace("%25", "%")
}

fn graph_id(id: &MessageId) -> Result<&str> {
    id.0.strip_prefix("graph:").filter(|value| !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control))
        .ok_or_else(|| invalid("invalid Graph message ID"))
}

fn search_term(text: &str) -> Result<String> {
    ensure!(!text.is_empty() && text.len() <= 1024 && !text.chars().any(char::is_control), "invalid Graph search");
    Ok(format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"")))
}

fn addresses(row: &Value, key: &str) -> String {
    row[key].as_array().into_iter().flatten().filter_map(|entry| {
        let addr = entry["emailAddress"]["address"].as_str()?;
        let name = entry["emailAddress"]["name"].as_str().unwrap_or("");
        Some(if name.is_empty() || name == addr { addr.to_owned() } else { format!("{name} <{addr}>") })
    }).collect::<Vec<_>>().join(", ")
}

fn summary(row: &Value) -> Result<MessageSummary> {
    let id = required_str(row, "id")?;
    let date = DateTime::parse_from_rfc3339(required_str(row, "receivedDateTime")?)
        .map_err(|_| invalid("invalid Graph received date"))?;
    let from = &row["from"]["emailAddress"];
    let mut flags = MessageFlags::empty();
    flags.set(MessageFlags::SEEN, row["isRead"].as_bool().ok_or_else(|| invalid("missing Graph read flag"))?);
    flags.set(MessageFlags::DRAFT, row["isDraft"].as_bool().unwrap_or(false));
    flags.set(MessageFlags::FLAGGED, row["flag"]["flagStatus"].as_str() == Some("flagged"));
    Ok(MessageSummary {
        headers: Arc::new(MessageHeaders {
            id: MessageId(format!("graph:{id}")),
            thread_id: row["conversationId"].as_str().map(str::to_owned),
            autocrypt_header: None,
            message_id: row["internetMessageId"].as_str().map(|value| value.trim_matches(['<', '>']).to_owned()),
            in_reply_to: None,
            references: Box::default(),
            from_name: from["name"].as_str().unwrap_or_default().to_owned(),
            from_address: from["address"].as_str().unwrap_or_default().to_owned(),
            to: addresses(row, "toRecipients"),
            cc: addresses(row, "ccRecipients"),
            bcc: addresses(row, "bccRecipients"),
            subject: row["subject"].as_str().unwrap_or("(no subject)").to_owned(),
            timestamp: date.timestamp(),
            date_label: date.format("%m-%d").to_string().into(),
            size: 0,
            has_attachment_hint: row["hasAttachments"].as_bool().unwrap_or(false),
            attachment_names_hint: Box::default(),
        }),
        flags,
    })
}

// Only complete single-change projections are merged. Graph can return the
// same message more than once in a delta round and does not guarantee order;
// discard an ambiguous snapshot rather than guessing which version is newer.
fn apply_delta(rows: &mut HashMap<MessageId, MessageSummary>, changed: &mut HashSet<MessageId>,
    changes: &[Value], limit: usize) -> Result<bool> {
    for row in changes {
        let id = MessageId(format!("graph:{}", required_str(row, "id")?));
        if !changed.insert(id.clone()) || changed.len() > MAX_PAGE * MAX_DELTA_PAGES {
            return Ok(false);
        }
        if row.get("@removed").is_some() {
            rows.remove(&id);
        } else {
            if SUMMARY.split(',').any(|key| row.get(key).is_none()) {
                return Ok(false);
            }
            rows.insert(id, summary(row)?);
        }
        if rows.len() > limit { return Ok(false); }
    }
    Ok(true)
}

fn inbox_watermark_filter(previous: Option<&InboxCheckpoint>, account: &str, mailbox: &str) -> Option<String> {
    let InboxCheckpoint::Graph { account: old_account, mailbox: old_folder, newest, .. } = previous? else {
        return None;
    };
    if old_account != account || old_folder != mailbox {
        return None;
    }
    let date = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(*newest)?;
    // Include the watermark timestamp, because multiple arrivals can have
    // the same timestamp. The checkpoint deduplicates by immutable ID.
    Some(format!("receivedDateTime ge {}", date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
}

fn graph_inbox_checkpoint(account: &str, mailbox: &str, rows: &[Value], previous: Option<&InboxCheckpoint>) -> Result<InboxCheck> {
    let old = match previous {
        Some(InboxCheckpoint::Graph { account: a, mailbox: m, newest, ids }) if a == account && m == mailbox => Some((*newest, ids)),
        _ => None,
    };
    let mut newest = old.map_or(i64::MIN, |(date, _)| date);
    let mut ids = old.map_or_else(HashSet::new, |(_, ids)| ids.clone());
    let mut count = 0;
    let mut candidate = None;
    let mut seen = HashSet::new();
    for row in rows {
        let id = required_str(row, "id")?.to_owned();
        if !seen.insert(id.clone()) { continue; }
        let timestamp = DateTime::parse_from_rfc3339(required_str(row, "receivedDateTime")?)
            .map_err(|_| invalid("invalid Graph arrival timestamp"))?.timestamp_millis();
        if old.is_some_and(|(date, known)| timestamp > date || (timestamp == date && !known.contains(&id))) {
            count += 1;
            candidate.get_or_insert_with(|| MessageId(format!("graph:{id}")));
        }
        if timestamp > newest {
            newest = timestamp;
            ids.clear();
        }
        if timestamp == newest { ids.insert(id); }
    }
    // If Graph keeps returning more same-millisecond IDs than we can store,
    // reset the baseline rather than incorrectly reporting old mail as new.
    if ids.len() > 4096 { return Ok(InboxCheck::default()); }
    Ok(InboxCheck { checkpoint: Some(InboxCheckpoint::Graph {
        account: account.to_owned(), mailbox: mailbox.to_owned(), newest, ids,
    }), count, candidate })
}

#[cfg(test)]
mod tests;
