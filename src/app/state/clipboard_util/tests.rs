use super::unix_clipboard_commands;

#[test]
fn wayland_copy_declares_text_plain_instead_of_sniffing_email_body() {
    // A git-send-email cover letter starts with "From:"; MIME sniffing
    // may otherwise advertise message/rfc822 rather than plain text.
    let (program, args) = unix_clipboard_commands()[0];
    assert_eq!(program, "wl-copy");
    assert_eq!(args.len(), 2);
    assert_eq!(args[0], "--type");
    assert_eq!(args[1], "text/plain");
}
