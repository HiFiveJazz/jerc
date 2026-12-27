use super::*;

#[test]
fn queued_outgoing_payload_survives_restart_and_is_private() {
    let root = tempfile::tempdir().unwrap();
    let store = Store {
        path: root.path().join("outbox").join("test.json"),
        readable: true,
    };
    let email = OutgoingMessage {
        from: "a@example.org".into(),
        to: "b@example.org".into(),
        cc: "".into(),
        bcc: "hidden@example.org".into(),
        subject: "test".into(),
        body: "hi".into(),
        html_body: None,
        attachments: vec![crate::model::OutgoingAttachment {
            filename: "a.txt".into(),
            content_type: "text/plain".into(),
            data: b"hello".to_vec(),
        }],
        custom_headers: vec![],
        in_reply_to: None,
        references: vec![],
        openpgp: None,
    };
    let queued = QueuedSend::new(email, None, None, None).unwrap();
    store.save(std::slice::from_ref(&queued)).unwrap();
    let saved = store.read().unwrap();
    assert_eq!(saved[0].message.bcc, "hidden@example.org");
    assert_eq!(saved[0].message.attachments[0].data, b"hello");
    assert_eq!(saved[0].state, SendState::Queued);
    let mut incomplete = serde_json::to_value(&saved[0]).unwrap();
    incomplete.as_object_mut().unwrap().remove("state");
    assert!(serde_json::from_value::<QueuedSend>(incomplete).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&store.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
