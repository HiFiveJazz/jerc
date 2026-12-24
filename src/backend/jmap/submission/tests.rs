use super::*;

fn outgoing() -> OutgoingMessage {
    OutgoingMessage {
        from: "Sender <sender@example.org>".into(),
        to: "to@example.net".into(),
        cc: "cc@example.net".into(),
        bcc: "hidden@example.net".into(),
        subject: "Native send".into(),
        body: "hello".into(),
        html_body: None,
        attachments: Vec::new(),
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        forwarded_raw: None,
    }
}

#[test]
fn envelope_keeps_bcc_but_mime_does_not_disclose_it() {
    let mut message = outgoing();
    message.attachments.push(crate::model::OutgoingAttachment {
        filename: "test.txt".into(),
        content_type: "text/plain".into(),
        data: b"attachment".to_vec(),
    });
    let email = crate::outgoing::build_outgoing(&message, "").unwrap();
    let envelope = submission_envelope(&email).unwrap();
    assert_eq!(envelope["mailFrom"]["email"], "sender@example.org");
    let recipients: HashSet<_> = envelope["rcptTo"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["email"].as_str().unwrap())
        .collect();
    assert_eq!(
        recipients,
        HashSet::from(["to@example.net", "cc@example.net", "hidden@example.net"])
    );
    let raw = String::from_utf8(email.formatted()).unwrap();
    assert!(!raw.contains("hidden@example.net"));
    assert!(raw.contains("test.txt"));
}

#[test]
fn identity_exact_match_precedes_domain_wildcard() {
    let identities = json!({"list": [
        {"id":"wild", "email":"*@example.org"}, {"id":"exact", "email":"sender@example.org"}
    ]});
    assert_eq!(
        select_identity(identities.clone(), "sender@example.org").unwrap(),
        "exact"
    );
    assert_eq!(
        select_identity(identities.clone(), "another@example.org").unwrap(),
        "wild"
    );
    assert!(select_identity(identities, "another@example.net").is_err());
    assert!(
        select_identity(
            json!({"list":[{"id":"x","email":"a@b"},{"id":"x","email":"a@b"}]}),
            "a@b"
        )
        .is_err()
    );
}

#[test]
fn submission_uses_capability_and_moves_one_email_to_multiple_targets() {
    let req = submission_request(
        "a",
        "i",
        "e",
        json!({}),
        "draft/1",
        &HashSet::from(["sent~1".into(), "archive".into()]),
    );
    assert!(
        req["using"]
            .as_array()
            .unwrap()
            .contains(&json!(JMAP_SUBMISSION))
    );
    let args = &req["methodCalls"][0][1];
    assert_eq!(args["create"]["m1"]["emailId"], "e");
    let patch = &args["onSuccessUpdateEmail"]["#m1"];
    assert_eq!(patch["mailboxIds/sent~01"], true);
    assert_eq!(patch["mailboxIds/archive"], true);
    assert_eq!(patch.get("mailboxIds/draft~11"), Some(&Value::Null));
    assert_eq!(patch.get("keywords/$draft"), Some(&Value::Null));
    assert!(args.get("onSuccessDestroyEmail").is_none());
}

#[test]
fn no_copy_destinations_destroy_only_after_acceptance() {
    let req = submission_request("a", "i", "e", json!({}), "draft", &HashSet::new());
    let args = &req["methodCalls"][0][1];
    assert_eq!(args["onSuccessDestroyEmail"], json!(["#m1"]));
    assert!(args.get("onSuccessUpdateEmail").is_none());
}

fn accepted() -> Value {
    json!(["EmailSubmission/set", {"accountId":"a", "created":{"m1":{"id":"s"}}}, "m1"])
}

#[test]
fn validates_implicit_email_set_and_preserves_confirmed_acceptance() {
    let updated = json!(["Email/set", {"accountId":"a", "updated":{"e":null}}, "m1"]);
    assert!(
        submission_result(
            json!({"methodResponses":[accepted(),updated]}),
            "a",
            "e",
            true
        )
        .unwrap()
    );
    let destroyed = json!(["Email/set", {"accountId":"a", "destroyed":["e"]}, "m1"]);
    assert!(
        submission_result(
            json!({"methodResponses":[accepted(),destroyed]}),
            "a",
            "e",
            false
        )
        .unwrap()
    );
    for bad in [
        json!(null),
        json!(["error", {"type":"serverFail"}, "m1"]),
        json!(["Email/set", {"accountId":"a", "updated":{"wrong":null}}, "m1"]),
        json!(["Email/set", {"accountId":"b", "updated":{"e":null}}, "m1"]),
        json!(["Email/set", {"accountId":"a", "notUpdated":{"e":{"type":"forbidden"}}}, "m1"]),
    ] {
        assert!(
            !submission_result(json!({"methodResponses":[accepted(),bad]}), "a", "e", true)
                .unwrap()
        );
    }
    assert!(
        !submission_result(json!({"methodResponses":[accepted()]}), "a", "e", true).unwrap()
    );
}

#[test]
fn rejected_or_uncorrelated_submission_is_not_accepted() {
    for first in [
        json!(["EmailSubmission/set", {"accountId":"a", "notCreated":{"m1":{"type":"forbiddenToSend"}}}, "m1"]),
        json!(["EmailSubmission/set", {"accountId":"a", "created":{"wrong":{"id":"s"}}}, "m1"]),
        json!(["EmailSubmission/set", {"accountId":"b", "created":{"m1":{"id":"s"}}}, "m1"]),
        json!(["EmailSubmission/set", {"accountId":"a", "created":{"m1":{"id":"s"}}}, "wrong"]),
    ] {
        assert!(submission_result(json!({"methodResponses":[first]}), "a", "e", true).is_err());
    }
}

#[test]
fn malformed_submission_invocation_is_rejected_but_filing_failure_preserves_acceptance() {
    for malformed in [
        json!({"method":"EmailSubmission/set", "arguments":{}, "callId":"m1"}),
        json!(["EmailSubmission/set", {}, "m1", "extra"]),
        json!(["EmailSubmission/set", "not an object", "m1"]),
        json!(["EmailSubmission/set", {}, 123]),
    ] {
        assert!(
            submission_result(json!({"methodResponses":[malformed]}), "a", "e", true).is_err()
        );
    }
    let wrong_call = json!(["Email/set", {"accountId":"a", "updated":{"e":null}}, "wrong"]);
    assert!(
        !submission_result(
            json!({"methodResponses":[accepted(),wrong_call]}),
            "a",
            "e",
            true
        )
        .unwrap()
    );
    let updated = json!(["Email/set", {"accountId":"a", "updated":{"e":null}}, "m1"]);
    assert!(
        !submission_result(
            json!({"methodResponses":[accepted(),updated.clone(),updated]}),
            "a",
            "e",
            true
        )
        .unwrap()
    );
}

#[test]
fn only_pre_import_network_failures_are_requeueable() {
    let offline = || BackendError::new(ErrorKind::Offline, "offline").into();
    assert_eq!(
        super::super::super::classify(&before_submission(offline())),
        ErrorKind::PreJmapSubmission
    );
    assert_eq!(
        super::super::super::classify(&after_import_started(offline())),
        ErrorKind::Offline
    );
    let oauth = BackendError::new(ErrorKind::PreSmtpOAuth, "oauth").into();
    assert_eq!(
        super::super::super::classify(&after_import_started(oauth)),
        ErrorKind::Offline
    );
}
