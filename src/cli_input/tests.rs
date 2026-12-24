use super::*;
#[test]
fn mailto_headers_and_body_are_decoded_without_header_injection() {
    let compose = parse_mailto(
        "mailto:a%2Bb@example.org?subject=Patch+review&cc=b%40example.org&body=Hi%0Aall",
    )
    .unwrap();
    assert_eq!(compose.to, "a+b@example.org");
    assert_eq!(compose.cc, "b@example.org");
    assert_eq!(compose.subject, "Patch review");
    assert_eq!(compose.body, "Hi\nall");
    assert!(parse_mailto("mailto:a@example.org?subject=Hello%0ABcc%3Ame@example.com").is_err());
}
#[test]
fn git_format_patch_becomes_unsent_draft_without_envelope() {
    let raw = b"From abcdef Mon Sep 17 00:00:00 2001\nFrom: Dev <dev@example.org>\nTo: list@example.org\nSubject: [PATCH] test\n\nMessage\n\ndiff --git a/a b/a\n";
    let draft = patch_draft(raw, "test.patch").unwrap();
    assert_eq!(draft.to, "list@example.org");
    assert_eq!(draft.subject, "[PATCH] test");
    assert!(draft.body.contains("diff --git a/a b/a"));
}
#[test]
fn mboxrd_restores_escaped_from_body_lines() {
    let raw = b"From a Fri Jan 01 00:00:00 2021\nFrom: a@example.org\nSubject: A\n\n>From someone\nFrom b Fri Jan 02 00:00:00 2021\nFrom: b@example.org\nSubject: B\n\nsecond\n";
    let mails = split_mbox(raw).unwrap();
    assert_eq!(mails.len(), 2);
    assert!(mails[0].windows(12).any(|w| w == b"From someone"));
}
#[test]
fn stdin_detects_git_format_patch_without_misclassifying_mbox() {
    assert_eq!(
        detect_stdin_kind(
            b"From deadbeef Mon Sep 17 00:00:00 2001\nSubject: [PATCH] fix\n\ntext\n"
        ),
        InputKind::Patch
    );
    assert_eq!(
        detect_stdin_kind(b"From alice Fri Nov 20 10:00:00 2026\nSubject: Hi\n\ntext\n"),
        InputKind::Mbox
    );
    assert_eq!(detect_stdin_kind(b"diff --git a/x b/x\n"), InputKind::Patch);
    assert_eq!(
        detect_stdin_kind(b"Subject: hi\n\nhello\n"),
        InputKind::Message
    );
}
#[test]
fn preview_is_temp_and_does_not_touch_user_mailboxes() {
    let temp = prepare_reader(InputKind::Patch, b"diff --git a/a b/b\n", "a.patch").unwrap();
    assert_eq!(fs::read_dir(temp.path().join("cur")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(temp.path().join("new")).unwrap().count(), 0);
}
