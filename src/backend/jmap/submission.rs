//! Native JMAP delivery. Before submission, the MIME message is uploaded and
//! imported into Drafts. Acceptance and subsequent filing are distinct results.
use super::*;
use crate::backend::NativeSendReceipt;
use crate::model::OutgoingMessage;

#[derive(Deserialize)]
struct Identity {
    id: String,
    email: String,
}

fn select_identity(value: Value, from: &str) -> Result<String> {
    let response: GetResponse<Identity> = decode_response(value, "Identity/get")?;
    ensure!(
        response.not_found.is_empty(),
        "JMAP identity list is incomplete"
    );
    let mut ids = HashSet::new();
    for row in &response.list {
        ensure!(
            !row.id.is_empty() && ids.insert(&row.id),
            "invalid JMAP identity IDs"
        );
    }
    // Prefer an exact address. RFC 8621 also allows identities with a
    // wildcard local part; only a matching domain is eligible in that case.
    if let Some(row) = response
        .list
        .iter()
        .find(|row| row.email.eq_ignore_ascii_case(from))
    {
        return Ok(row.id.clone());
    }
    if let Some((_, domain)) = from.rsplit_once('@')
        && let Some(row) = response.list.iter().find(|row| {
            row.email
                .strip_prefix("*@")
                .is_some_and(|allowed| allowed.eq_ignore_ascii_case(domain))
        })
    {
        return Ok(row.id.clone());
    }
    bail!("JMAP has no sending identity for the configured From address")
}

/// Build the explicit SMTP envelope from lettre (which includes Bcc), not
/// from the formatted MIME bytes (which intentionally omit the Bcc header).
fn submission_envelope(email: &lettre::Message) -> Result<Value> {
    let envelope = email.envelope();
    let from = envelope
        .from()
        .ok_or_else(|| anyhow!("missing submission envelope sender"))?;
    ensure!(
        !envelope.to().is_empty(),
        "missing submission envelope recipients"
    );
    Ok(
        json!({"mailFrom": {"email": from.to_string(), "parameters": null},
        "rcptTo": envelope.to().iter().map(|address| json!({"email": address.to_string(), "parameters": null})).collect::<Vec<_>>() }),
    )
}

fn submission_request(
    account: &str,
    identity: &str,
    email: &str,
    envelope: Value,
    drafts: &str,
    targets: &HashSet<String>,
) -> Value {
    let mut args = json!({"accountId": account, "create": {"m1": {
        "identityId": identity, "emailId": email, "envelope": envelope
    }}});
    if targets.is_empty() {
        args["onSuccessDestroyEmail"] = json!(["#m1"]);
    } else {
        let mut patch = serde_json::Map::new();
        patch.insert("keywords/$draft".into(), Value::Null);
        if !targets.contains(drafts) {
            patch.insert(
                format!("mailboxIds/{}", pointer_segment(drafts)),
                Value::Null,
            );
        }
        for target in targets {
            patch.insert(
                format!("mailboxIds/{}", pointer_segment(target)),
                Value::Bool(true),
            );
        }
        args["onSuccessUpdateEmail"] = json!({"#m1": patch});
    }
    method_request("EmailSubmission/set", args)
}

/// JMAP method invocations are three-element arrays, unlike the object
/// arguments decoded by decode_response. Keep object validation strict there.
fn decode_submission_invocation(value: &Value, label: &str) -> Result<(String, Value, String)> {
    let invalid = || {
        BackendError::new(
            ErrorKind::InvalidResponse,
            format!("invalid JMAP {label} invocation"),
        )
    };
    if !value.as_array().is_some_and(|parts| parts.len() == 3) {
        return Err(invalid().into());
    }
    serde_json::from_value(value.clone()).map_err(|_| invalid().into())
}

/// Once the first response confirms submission, nothing in the implicit
/// Email/set result can turn it into a send error (RFC 8621 §7.5).
fn submission_result(reply: Value, account: &str, email: &str, keep: bool) -> Result<bool> {
    // Parse the first response separately: a malformed *second* response
    // must not erase a confirmed send.
    let mut responses = reply
        .get("methodResponses")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("JMAP submission response missing method results"))?
        .iter();
    let first = decode_submission_invocation(
        responses
            .next()
            .ok_or_else(|| anyhow!("empty JMAP submission response"))?,
        "EmailSubmission/set",
    )?;
    let created = extract_correlated(first, "EmailSubmission/set", "m1")?;
    validate_account(&created, account)?;
    let result: ImportResponse = decode_response(created, "EmailSubmission/set")?;
    let successes = result.created.unwrap_or_default();
    let failures = result.not_created.unwrap_or_default();
    if successes.is_empty()
        && failures.len() == 1
        && failures
            .get("m1")
            .is_some_and(|failure| !failure.kind.is_empty())
    {
        return Err(BackendError::new(
            ErrorKind::Other,
            "JMAP submission rejected; server draft retained",
        )
        .into());
    }
    ensure!(
        successes.len() == 1
            && failures.is_empty()
            && successes.get("m1").is_some_and(|row| !row.id.is_empty()),
        "JMAP submission result uncertain; verify Sent before retrying"
    );
    let filing = (|| -> Result<()> {
        let response = responses
            .next()
            .ok_or_else(|| anyhow!("missing implicit Email/set result"))?;
        ensure!(
            responses.next().is_none(),
            "unexpected implicit Email/set results"
        );
        let response = extract_correlated(
            decode_submission_invocation(response, "Email/set")?,
            "Email/set",
            "m1",
        )?;
        validate_account(&response, account)?;
        let expected = HashSet::from([email.to_owned()]);
        let empty = HashSet::new();
        let (updates, destroys) = if keep {
            (&expected, &empty)
        } else {
            (&empty, &expected)
        };
        validate_set_result(response, updates, destroys)?.finish()
    })();
    Ok(filing.is_ok())
}

struct PreparedSubmission {
    email: lettre::Message,
    raw: Vec<u8>,
    identity: String,
    drafts: String,
    targets: HashSet<String>,
    sent: Option<String>,
    affected: Vec<String>,
}

impl JmapBackend {
    fn identity_for(&mut self, from: &str) -> Result<String> {
        if let Some(cached) = self
            .shared
            .lock()
            .ok()
            .and_then(|shared| shared.identities.clone())
        {
            return select_identity(cached, from);
        }
        let response = self.call(
            "Identity/get",
            json!({"ids": null, "properties": ["id", "email"]}),
        )?;
        // Validate even if the configured identity is unavailable, so a
        // malformed provider response is not retained for future sends.
        let parsed: GetResponse<Identity> = decode_response(response.clone(), "Identity/get")?;
        ensure!(
            parsed.not_found.is_empty() && !parsed.list.is_empty(),
            "JMAP has no usable sending identities"
        );
        ensure!(
            parsed
                .list
                .iter()
                .all(|identity| !identity.id.is_empty() && !identity.email.is_empty()),
            "invalid JMAP sender identity"
        );
        if let Ok(mut shared) = self.shared.lock() {
            shared.identities = Some(response.clone());
        }
        select_identity(response, from)
    }

    fn prepare_submission(
        &mut self,
        message: &OutgoingMessage,
        sent_mailbox: Option<&str>,
        copy_to: Option<&[String]>,
    ) -> Result<PreparedSubmission> {
        let (email, raw) = crate::outgoing::prepare_wire(message, self.source.username())?;
        let from = email
            .envelope()
            .from()
            .ok_or_else(|| anyhow!("missing submission sender"))?
            .to_string();
        self.load_mailboxes()?;
        ensure!(
            self.session()?.submission,
            "JMAP submission capability changed; retry after refreshing"
        );
        let identity = self.identity_for(&from)?;
        let role_name = |role| {
            self.mailbox_names
                .iter()
                .find(|(_, id)| {
                    self.mailboxes
                        .get(*id)
                        .is_some_and(|mailbox| mailbox.role == role)
                })
                .map(|(name, _)| name.clone())
        };
        let drafts_name = role_name(MailboxRole::Drafts)
            .ok_or_else(|| anyhow!("JMAP submission requires a Drafts mailbox"))?;
        let drafts = self.mailbox_names[&drafts_name].clone();
        let sent = role_name(MailboxRole::Sent).or_else(|| sent_mailbox.map(str::to_owned));
        let names = match copy_to {
            Some(names) => names.to_vec(),
            None => vec![sent.clone().ok_or_else(|| {
                anyhow!("JMAP has no Sent mailbox; configure copy_to or disable Sent copies")
            })?],
        };
        // Resolve all targets before importing or sending; invalid explicit
        // folders cannot silently cause lost copies or a fallback submission.
        let targets = names
            .iter()
            .map(|name| {
                self.mailbox_names
                    .get(name)
                    .cloned()
                    .ok_or_else(|| anyhow!("JMAP Sent-copy mailbox not found: {name}"))
            })
            .collect::<Result<HashSet<_>>>()?;
        let mut affected = names;
        if !affected.contains(&drafts_name) {
            affected.push(drafts_name);
        }
        Ok(PreparedSubmission {
            email,
            raw,
            identity,
            drafts,
            targets,
            sent,
            affected,
        })
    }

    pub(super) fn submit_delayed_native(&mut self, message: &OutgoingMessage,
        sent_mailbox: Option<&str>, copy_to: Option<&[String]>, due_ms: u64) -> Result<Option<String>> {
        if self.native_submission.is_none() { return Ok(None); }
        self.connect().map_err(before_submission)?;
        let max = self.session()?.max_delayed_send;
        let remaining = || {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default().as_millis().min(u128::from(u64::MAX)) as u64;
            due_ms.saturating_sub(now).div_ceil(1000)
        };
        if max == 0 || remaining() == 0 || remaining() > max { return Ok(None); }

        let PreparedSubmission { email, raw, identity, drafts, targets, .. } =
            self.prepare_submission(message, sent_mailbox, copy_to).map_err(before_submission)?;
        let mut envelope = submission_envelope(&email)?;
        let email_id = self.import_message(&drafts, &raw, json!({"$draft": true, "$seen": true}))
            .map_err(after_import_started)?;
        let account = self.session()?.account_id.clone();
        // RFC 4865 HOLDFOR is a positive number of seconds. Recalculate
        // after uploading and round up so the server never releases early.
        envelope["mailFrom"]["parameters"] = json!({"HOLDFOR": remaining().max(1).to_string()});
        let request = submission_request(&account, &identity, &email_id, envelope, &drafts, &targets);
        let reply = self.send_request(&request).map_err(after_import_started)?;
        // Confirm the precise submission ID before recording it locally.
        // The existing response validator distinguishes acceptance from
        // filing errors. Never fall back after the create request.
        let response = reply["methodResponses"].get(0)
            .ok_or_else(|| anyhow!("missing scheduled submission response"))?;
        let created = extract_correlated(decode_submission_invocation(response, "EmailSubmission/set")?,
            "EmailSubmission/set", "m1")?;
        validate_account(&created, &account)?;
        let id = created["created"]["m1"]["id"].as_str().filter(|id| !id.is_empty())
            .context("scheduled submission ID missing")?.to_owned();
        let filed = submission_result(reply, &account, &email_id, !targets.is_empty())?;
        // A successful creation alone does not prove the server honored the
        // delay. Read the immutable server-set sendAt, but retain the ID even
        // if validation fails so cancellation remains possible.
        let verified = self.call("EmailSubmission/get", json!({"ids": [&id],
            "properties": ["id", "sendAt"]})).ok().is_some_and(|response| {
                response["list"].as_array().is_some_and(|list| list.len() == 1
                    && list[0]["id"].as_str() == Some(id.as_str())
                    && list[0]["sendAt"].as_str().and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                        .is_some_and(|date| u64::try_from(date.timestamp_millis()).is_ok_and(|actual| actual >= due_ms)))
            });
        Ok(Some(json!({"accountId": account, "id": id, "verified": verified, "filed": filed}).to_string()))
    }

    pub(super) fn check_delayed_native(&mut self, submission: &str, cancel: bool) -> Result<bool> {
        self.connect()?;
        ensure!(self.session()?.submission, "JMAP submission unavailable");
        let reference: Value = serde_json::from_str(submission).context("invalid saved submission reference")?;
        ensure!(reference["accountId"].as_str() == Some(self.session()?.account_id.as_str()),
            "JMAP submission belongs to another account");
        let submission = reference["id"].as_str().filter(|id| !id.is_empty()).context("missing submission ID")?;
        if cancel {
            let mut update = serde_json::Map::new();
            update.insert(submission.to_owned(), json!({"undoStatus": "canceled"}));
            let response = self.call("EmailSubmission/set", json!({"update": update}))?;
            validate_set_result(response, &HashSet::from([submission.to_owned()]), &HashSet::new())?.finish()?;
            return Ok(true);
        }
        let response = self.call("EmailSubmission/get", json!({"ids": [submission], "properties": ["id", "undoStatus"]}))?;
        let list = response["list"].as_array().context("invalid submission list")?;
        if list.is_empty() && response["notFound"].as_array().is_some_and(|ids| ids.len() == 1 && ids[0].as_str() == Some(submission)) {
            return Err(BackendError::new(ErrorKind::StaleState,
                "scheduled submission no longer listed; verify on server").into());
        }
        ensure!(list.len() == 1 && list[0]["id"].as_str() == Some(submission)
            && response["notFound"].as_array().is_none_or(Vec::is_empty), "invalid scheduled submission response");
        match list[0]["undoStatus"].as_str() {
            Some("pending") => Ok(false),
            Some("final" | "canceled") => Ok(true),
            _ => bail!("unknown submission status"),
        }
    }

    pub(super) fn submit_native(
        &mut self,
        message: &OutgoingMessage,
        sent_mailbox: Option<&str>,
        copy_to: Option<&[String]>,
    ) -> Result<Option<NativeSendReceipt>> {
        let Some(required) = self.native_submission else {
            return Ok(None);
        };
        self.connect().map_err(before_submission)?;
        if !self.session()?.submission {
            ensure!(
                !required,
                "JMAP server does not advertise submission; configure an SMTP transport if available"
            );
            return Ok(None);
        }
        let PreparedSubmission {
            email,
            raw,
            identity,
            drafts,
            targets,
            sent,
            affected,
        } = self
            .prepare_submission(message, sent_mailbox, copy_to)
            .map_err(before_submission)?;
        let envelope = submission_envelope(&email)?;
        // No existing server draft is ever submitted/deleted speculatively.
        // The composer retires the original draft only after acceptance.
        let email_id = self
            .import_message(&drafts, &raw, json!({"$draft": true, "$seen": true}))
            .map_err(after_import_started)?;
        let account = self.session()?.account_id.clone();
        let request =
            submission_request(&account, &identity, &email_id, envelope, &drafts, &targets);
        // Never automatically retry or fall back after this point, even on a
        // transport failure or a malformed response: delivery is uncertain.
        let response = self.send_request(&request).map_err(after_import_started)?;
        let filed = submission_result(response, &account, &email_id, !targets.is_empty())?;
        Ok(Some(NativeSendReceipt {
            sent_mailbox: sent,
            affected_mailboxes: affected,
            sent_copy_saved: filed && !targets.is_empty(),
            sent_copy_warning: (!filed).then(|| {
                if targets.is_empty() {
                    "Could not confirm removal of the temporary draft; check Drafts".to_owned()
                } else {
                    "Could not confirm the Sent copy; check Drafts and Sent".to_owned()
                }
            }),
        }))
    }
}

// Only pre-import connection failures can safely requeue without even
// creating a duplicate server draft. Preserve all other error categories.
fn before_submission(error: anyhow::Error) -> anyhow::Error {
    if super::super::classify(&error).is_connection_failure() {
        BackendError::new(
            ErrorKind::PreJmapSubmission,
            "network unavailable before JMAP submission",
        )
        .into()
    } else {
        error
    }
}

// Once importing starts, keep ambiguous outcomes out of automatic replay.
fn after_import_started(error: anyhow::Error) -> anyhow::Error {
    if matches!(
        super::super::classify(&error),
        ErrorKind::PreSmtpOAuth | ErrorKind::PreJmapSubmission
    ) {
        BackendError::new(
            ErrorKind::Offline,
            "network unavailable after JMAP import started; verify Drafts and Sent before retrying",
        )
        .into()
    } else {
        error
    }
}

#[cfg(test)]
mod tests;
