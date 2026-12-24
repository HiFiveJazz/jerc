use super::*;
fn message() -> Value {
    json!({"bodyStructure":{"type":"multipart/mixed","subParts":[{"type":"text/plain"},{"type":"application/pdf"}]},
        "textBody":[{"type":"text/plain","partId":"1"}], "htmlBody":[{"type":"text/plain","partId":"1"}],
        "bodyValues":{"1":{"value":"hello","isTruncated":false,"isEncodingProblem":false}},
        "attachments":[{"type":"application/pdf","name":"report.pdf","blobId":"b1","size":15000000}]})
}
#[test]
fn large_attachment_does_not_require_mime_to_render() {
    let body = selective_body(MessageId("id".into()), &message())
        .unwrap()
        .unwrap();
    assert_eq!(body.plain_text.as_deref(), Some("hello"));
    assert_eq!(body.attachment_names, vec!["report.pdf"]);
    assert!(body.html_source.is_none());
}
#[test]
fn related_inline_image_does_not_require_raw_mime() {
    let image = json!({"type":"image/png","name":"large.png","blobId":"image-blob",
        "partId":"2","size":17000000,"cid":"image-id","disposition":"inline"});
    let email = json!({
        "bodyStructure":{"type":"multipart/related","subParts":[
            {"type":"multipart/alternative","subParts":[
                {"type":"text/plain","partId":"1.1"}, {"type":"text/html","partId":"1.2"}]},
            image.clone()]},
        "textBody":[{"type":"text/plain","partId":"1.1"}],
        "htmlBody":[{"type":"text/html","partId":"1.2"}, image.clone()],
        "bodyValues":{
            "1.1":{"value":"hello","isTruncated":false,"isEncodingProblem":false},
            "1.2":{"value":"<img src=\"cid:image-id\">","isTruncated":false,"isEncodingProblem":false}},
        "attachments":[]});
    let body = selective_body(MessageId("id".into()), &email)
        .unwrap()
        .unwrap();
    assert_eq!(body.plain_text.as_deref(), Some("hello"));
    assert_eq!(
        body.html_source.as_deref(),
        Some("<img src=\"cid:image-id\">")
    );
    assert_eq!(body.attachment_names, vec!["large.png"]);
    let mut email = email;
    email["attachments"] = json!([image]);
    assert_eq!(attachment_refs(&email).unwrap().len(), 1);
}

#[test]
fn truncated_or_complex_bodies_fall_back() {
    let mut email = message();
    email["bodyValues"]["1"]["isTruncated"] = json!(true);
    assert!(
        selective_body(MessageId("id".into()), &email)
            .unwrap()
            .is_none()
    );
    email = message();
    email["bodyStructure"]["type"] = json!("multipart/signed");
    assert!(attachment_refs(&email).is_none());
    email = message();
    email["attachments"][0]["cid"] = json!("inline");
    assert!(attachment_refs(&email).is_none());
}
