//! Reader navigation, reply labels and message mark helpers.
use super::*;

pub(super) fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = ProcessCommand::new("rundll32.exe");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = ProcessCommand::new("open");
        command.arg(url);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = ProcessCommand::new("xdg-open");
        command.arg(url);
        command
    };
    #[cfg(not(any(unix, target_os = "windows")))]
    return Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "opening URLs is unsupported on this platform",
    ));

    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().map(|_| ())
}

/// The email is data, not a trusted local HTML document. Sandbox its
/// document with an opaque origin and block script/subresource/form loads.
fn isolated_browser_document(html: &str) -> String {
    let document = format!(
        r#"<!doctype html><meta charset=utf-8><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-src 'none'">{html}"#
    );
    let escaped = document
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<!doctype html><meta charset=utf-8><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; frame-src 'self'; base-uri 'none'; form-action 'none'"><title>Jerc email preview</title><style>html,body,iframe{{margin:0;border:0;width:100%;height:100%}}</style><iframe sandbox="" referrerpolicy="no-referrer" srcdoc="{escaped}"></iframe>"#
    )
}

pub(super) fn write_browser_preview(filename: &str, html: &str) -> anyhow::Result<PathBuf> {
    use std::io::Write;
    anyhow::ensure!(
        matches!(filename, "message.html" | "compose-preview.html"),
        "invalid preview filename"
    );
    let directory = dirs::cache_dir()
        .ok_or_else(|| anyhow::anyhow!("no private cache directory"))?
        .join("jerc")
        .join("browser");
    std::fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir: std::fs::File = open(
            &directory,
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into();
        anyhow::ensure!(
            dir.metadata()?.uid() == rustix::process::geteuid().as_raw(),
            "preview directory has the wrong owner"
        );
        dir.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    let path = directory.join(filename);
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(isolated_browser_document(html).as_bytes())?;
    file.persist(&path)?;
    Ok(path)
}

#[cfg(test)]
#[path = "browser_security_tests.rs"]
mod browser_security_tests;

pub(super) fn message_view_offset(
    current_offset: usize,
    index: usize,
    len: usize,
    height: usize,
) -> usize {
    if len == 0 {
        return 0;
    }
    let height = height.max(1).min(len);
    reveal_row(
        current_offset,
        index.min(len - 1),
        height,
        len.saturating_sub(height),
        MESSAGE_SCROLL_OFF,
    )
}

pub(super) fn reply_date_label(message: &MessageSummary) -> String {
    if message.timestamp <= 0 {
        return "the previous message".to_owned();
    }
    DateTime::<Utc>::from_timestamp(message.timestamp, 0)
        .map(|utc| utc.with_timezone(&Local))
        .map_or_else(
            || "the previous message".to_owned(),
            |local| local.format("%a %b %-d, %Y at %-I:%M %p %Z").to_string(),
        )
}

pub(super) fn reply_attribution(message: &MessageSummary) -> String {
    let author = if message.from_name.trim().is_empty() {
        message.from_address.trim()
    } else {
        message.from_name.trim()
    };
    format!("On {}, {} wrote:", reply_date_label(message), author)
}

/// A range is marked as a group: if fully marked, Space unmarks all of it.
pub(super) fn toggle_message_marks(marked: &mut HashSet<MessageId>, ids: &[MessageId]) {
    crate::app::vim::toggle_group(marked, ids);
}
