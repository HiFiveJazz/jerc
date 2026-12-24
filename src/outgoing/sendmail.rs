//! Direct sendmail-compatible local submission, with no shell or SMTP credentials.
//! Recipients come from the RFC 5321 envelope, not just visible To/Cc fields,
//! so Bcc reaches the MTA without being disclosed as a message header.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::model::OutgoingMessage;
use crate::outgoing::{MailSender, SendReceipt};

#[derive(Debug)]
pub struct SendmailSender {
    executable: PathBuf,
}

impl SendmailSender {
    pub fn from_outgoing(outgoing: &str) -> Result<Option<Self>> {
        let path = if outgoing.starts_with("sendmail://") {
            let url = url::Url::parse(outgoing).context("parsing sendmail outgoing URL")?;
            if url.host_str().is_some() || url.query().is_some() || url.fragment().is_some() {
                bail!("sendmail:// must contain an absolute executable path only");
            }
            percent_encoding::percent_decode_str(url.path())
                .decode_utf8()
                .context("sendmail path is not valid UTF-8")?
                .into_owned()
        } else if outgoing.starts_with('/') && !outgoing.contains("://") {
            // sendmail compatibility: outgoing = "/usr/sbin/sendmail"
            outgoing.to_owned()
        } else {
            return Ok(None);
        };
        let executable = Path::new(&path);
        if !executable.is_absolute() || !executable.is_file() {
            bail!("sendmail outgoing requires an existing absolute executable path");
        }
        Ok(Some(Self {
            executable: executable.to_path_buf(),
        }))
    }
}

impl MailSender for SendmailSender {
    fn send(&mut self, message: &OutgoingMessage) -> Result<SendReceipt> {
        let email = crate::outgoing::build_outgoing(message, &message.from)?;
        let raw_message = email.formatted();
        let envelope = email.envelope();
        let mut command = Command::new(&self.executable);
        command.arg("-i"); // Do not treat a dot-only line as end of message.
        if let Some(from) = envelope.from() {
            command.arg("-f").arg(from);
        }
        // End options before user-provided recipients (required for Postfix's
        // sendmail compatibility interface). Never interpolate into a shell.
        command.arg("--");
        if envelope.to().is_empty() {
            bail!("no envelope recipients for sendmail");
        }
        for recipient in envelope.to() {
            command.arg(recipient);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting sendmail executable")?;
        let write_error = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("sendmail stdin unavailable"))?
            .write_all(&raw_message)
            .err();
        let output = child
            .wait_with_output()
            .context("waiting for sendmail submission")?;
        if let Some(error) = write_error {
            return Err(error).context("writing email to sendmail");
        }
        if !output.status.success() {
            // Avoid echoing arbitrary stderr which could contain mail headers or
            // secrets injected by the local MTA.
            bail!(
                "sendmail rejected submission (exit status {})",
                output.status
            );
        }
        Ok(SendReceipt {
            raw_message,
            smtp_status: "queued locally".to_owned(),
            server_files_sent_copy: false,
        })
    }
}

#[cfg(test)]
mod tests;
