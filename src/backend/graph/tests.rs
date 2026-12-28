use super::*;

fn row(id: &str, date: &str, seen: bool) -> Value {
    json!({
        "id": id,
        "conversationId": "thread",
        "internetMessageId": "<message@example.org>",
        "subject": "日本語 — résumé",
        "from": {"emailAddress": {"name": "Sender", "address": "sender@example.org"}},
        "toRecipients": [{"emailAddress": {"name": "", "address": "user@example.org"}}],
        "ccRecipients": [],
        "bccRecipients": [],
        "receivedDateTime": date,
        "isRead": seen,
        "isDraft": false,
        "hasAttachments": true,
        "flag": {"flagStatus": "flagged"}
    })
}

#[test]
fn graph_continuations_never_send_tokens_to_other_origins() {
    let valid = "https://graph.microsoft.com/v1.0/me/messages?$skiptoken=opaque%2F%3D";
    assert_eq!(next_link(&json!({"@odata.nextLink": valid})).unwrap().as_deref(), Some(valid));
    for invalid in [
        "http://graph.microsoft.com/v1.0/me/messages",
        "https://graph.microsoft.com.evil.example/v1.0/me/messages",
        "https://graph.microsoft.com@evil.example/v1.0/me/messages",
        "https://user@graph.microsoft.com/v1.0/me/messages",
        "https://graph.microsoft.com:8443/v1.0/me/messages",
        "https://graph.microsoft.com/beta/me/messages",
        "https://graph.microsoft.com/v1.0/me/messages#fragment",
    ] {
        assert!(approved_url(invalid).is_err());
    }
    let path = endpoint(&["me", "messages", "a/b?x#y"]);
    assert!(path.contains("a%2Fb%3Fx%23y"), "{path}");
}

#[test]
fn graph_rows_keep_unicode_flags_attachment_and_thread_identity() {
    let summary = summary(&row("opaque+/=", "2026-12-28T09:00:00Z", false)).unwrap();
    assert_eq!(summary.id.0, "graph:opaque+/=");
    assert_eq!(summary.subject, "日本語 — résumé");
    assert_eq!(summary.from_address, "sender@example.org");
    assert_eq!(summary.thread_id.as_deref(), Some("thread"));
    assert_eq!(summary.message_id.as_deref(), Some("message@example.org"));
    assert!(summary.unread());
    assert!(summary.has_attachment_hint);
    assert_eq!(summary.flags.flag_color(), Some(FlagColor::Red));
    assert_eq!(graph_id(&summary.id).unwrap(), "opaque+/=");
    assert!(graph_id(&MessageId("imap-uid:1:2".into())).is_err());
}

#[test]
fn graph_inbox_initial_poll_and_read_changes_are_not_new_mail() {
    let a = "2026-12-28T09:00:00Z";
    let b = "2026-12-28T09:01:00Z";
    let first = graph_inbox_checkpoint("account", "inbox", &[row("old", a, false)], None).unwrap();
    assert_eq!(first.count, 0);
    let second = graph_inbox_checkpoint("account", "inbox", &[row("old", a, true)], first.checkpoint.as_ref()).unwrap();
    assert_eq!(second.count, 0);
    let third = graph_inbox_checkpoint("account", "inbox", &[row("new", b, false), row("old", a, true)], second.checkpoint.as_ref()).unwrap();
    assert_eq!(third.count, 1);
    assert_eq!(third.candidate, Some(MessageId("graph:new".into())));
    let fourth = graph_inbox_checkpoint("account", "inbox", &[row("old", a, true)], third.checkpoint.as_ref()).unwrap();
    assert_eq!(fourth.count, 0);
    let fifth = graph_inbox_checkpoint("account", "inbox", &[row("same-time", b, false)], fourth.checkpoint.as_ref()).unwrap();
    assert_eq!(fifth.count, 1);
    let switched = graph_inbox_checkpoint("other-account", "inbox", &[row("same-time", b, false)], fifth.checkpoint.as_ref()).unwrap();
    assert_eq!(switched.count, 0);
}

#[test]
fn graph_delta_merges_full_records_and_removes_tombstones() {
    let date = "2026-12-28T09:00:00Z";
    let mut rows = HashMap::new();
    let mut changed = HashSet::new();
    assert!(apply_delta(&mut rows, &mut changed, &[row("a", date, false), row("b", date, false)], 2).unwrap());
    changed.clear();
    assert!(apply_delta(&mut rows, &mut changed, &[row("a", date, true), json!({"id":"b", "@removed":{"reason":"deleted"}})], 2).unwrap());
    assert_eq!(rows.len(), 1);
    assert!(!rows[&MessageId("graph:a".into())].unread());
    assert!(!apply_delta(&mut rows, &mut changed, &[row("a", date, false)], 2).unwrap());
    changed.clear();
    assert!(!apply_delta(&mut rows, &mut changed, &[json!({"id":"a","isRead":false})], 2).unwrap());
    assert!(!apply_delta(&mut rows, &mut changed, &[row("c", date, false), row("d", date, false)], 2).unwrap());
}

#[test]
fn graph_cache_identity_is_bound_to_account_and_folder() {
    let a = CacheIdentity::Graph { account_id: "a".into(), mailbox_id: "inbox".into() };
    let b = CacheIdentity::Graph { account_id: "b".into(), mailbox_id: "inbox".into() };
    let c = CacheIdentity::Graph { account_id: "a".into(), mailbox_id: "trash".into() };
    assert!(a.same_generation(&a.generation()));
    assert!(!a.same_generation(&b));
    assert!(!a.same_generation(&c));
    assert!(a.accepts(&MessageId("graph:abcd".into())));
    assert!(!a.accepts(&MessageId("imap-uid:1:2".into())));
    assert_eq!(a.uid_validity(), None);
}

#[test]
fn graph_folder_paths_escape_slashes_and_percent() {
    for value in ["日本語", "Work/2026", "%2F", "%25"] {
        assert_eq!(unescape_folder(&escape_folder(value)), value);
    }
}

#[test]
fn graph_config_has_no_imap_or_smtp_and_scheduling_fails_closed() {
    let mut config: crate::config::Config = toml::from_str(r#"
[[accounts]]
name = "Outlook"
email = "me@example.org"
source = "graph"
[accounts.oauth]
provider = "microsoft"
client_id = "example-public-client"
"#).unwrap();
    let account = &mut config.accounts[0];
    account.normalize_shorthand().unwrap();
    assert_eq!(account.outgoing.as_deref(), Some("graph"));
    assert_eq!(account.oauth.as_ref().unwrap().credential_namespace.as_deref(), Some("graph"));
    assert!(crate::outgoing::from_account(account).unwrap().is_none());
    let graph = GraphBackend::new(account).unwrap();
    assert_eq!(graph.capabilities().max_delayed_send, 0);
    assert!(graph.capabilities().flags);
    account.outgoing = Some("smtp".into());
    assert!(account.normalize_shorthand().is_err());
}
