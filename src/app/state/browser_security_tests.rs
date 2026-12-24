use super::*;

#[test]
fn browser_content_cannot_escape_the_sandbox_attribute() {
    let preview = isolated_browser_document(
        r#"" autofocus onfocus="alert(1)"><script>alert(2)</script><img src="https://tracker.invalid/x">"#,
    );
    assert!(preview.contains(r#"sandbox="" referrerpolicy="no-referrer" srcdoc=""#));
    assert!(preview.contains("default-src 'none'"));
    assert!(preview.contains("&lt;script&gt;alert(2)&lt;/script&gt;"));
    assert!(!preview.contains("<script>"));
    assert!(preview.contains("&quot; autofocus onfocus=&quot;alert(1)&quot;&gt;"));
}
