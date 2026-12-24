//! Resolve explicitly configured credentials without passing secrets as arguments.
use anyhow::{Context, Result, ensure};
use std::{fs, io::Read, path::Path, process::Command, time::Duration};

const MAX_SECRET: usize = 16 * 1024;

fn secret(bytes: Vec<u8>) -> Result<String> {
    let mut value = String::from_utf8(bytes).context("credential is not UTF-8")?;
    value.truncate(value.trim_end_matches(['\n', '\r']).len());
    ensure!(!value.is_empty(), "credential is empty");
    ensure!(!value.contains('\0'), "credential contains a NUL byte");
    Ok(value)
}

/// Open once, check the actual descriptor and bound the read. Shared by
/// password files, native OAuth tokens and durable unsent email.
pub(crate) fn read_private(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    let opened: std::io::Result<fs::File> = {
        use rustix::fs::{Mode, OFlags, open};
        open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(Into::into)
        .map_err(Into::into)
    };
    #[cfg(not(unix))]
    let opened = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            anyhow::bail!("private file must not be a symlink")
        }
        Ok(_) => fs::File::open(path),
        Err(error) => Err(error),
    };
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("opening private file"),
    };
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "private path must be a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.mode() & 0o077 == 0,
            "private file must be owner-only (chmod 600)"
        );
        ensure!(
            meta.uid() == rustix::process::geteuid().as_raw(),
            "private file must belong to the current user"
        );
    }
    ensure!(
        meta.len() <= limit,
        "private file exceeds maximum supported size"
    );
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "private file exceeds maximum supported size"
    );
    Ok(Some(bytes))
}

pub(crate) fn private_file_credential(command: &str) -> Result<Option<String>> {
    let Some(filename) = command.strip_prefix("@file:") else {
        return Ok(None);
    };
    let path = Path::new(filename);
    ensure!(path.is_absolute(), "credential file path must be absolute");
    let bytes = read_private(path, MAX_SECRET as u64)?.context("credential file is missing")?;
    secret(bytes).map(Some)
}

/// @keyring:<label> is a read-only lookup in the user's system keyring.
/// Provision the secret using the system's own keyring UI or CLI.
fn keyring_command(label: &str) -> Result<Command> {
    ensure!(
        !label.is_empty()
            && !label.starts_with('-')
            && label.len() <= 256
            && !label.chars().any(char::is_control),
        "invalid keyring credential label"
    );
    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("secret-tool");
        cmd.args(["lookup", "application", "jerc", "account", label]);
        Ok(cmd)
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("/usr/bin/security");
        cmd.args(["find-generic-password", "-s", "jerc", "-a", label, "-w"]);
        Ok(cmd)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        anyhow::bail!(
            "system keyring lookup is unsupported on this platform; use an external credential command"
        )
    }
}

pub(crate) fn run_credential_command(command: &str) -> Result<String> {
    if let Some(value) = private_file_credential(command)? {
        return Ok(value);
    }
    let mut helper = if let Some(label) = command.strip_prefix("@keyring:") {
        keyring_command(label)?
    } else {
        #[cfg(unix)]
        {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", command]);
            cmd
        }
        #[cfg(windows)]
        {
            let mut cmd = Command::new("cmd");
            cmd.args(["/C", command]);
            cmd
        }
        #[cfg(not(any(unix, windows)))]
        {
            anyhow::bail!("credential commands are unsupported on this platform")
        }
    };
    let output =
        crate::process_safety::run(&mut helper, None, MAX_SECRET, 0, Duration::from_secs(30))?;
    ensure!(
        output.status.success(),
        "credential helper failed; check your configured command or unlock your keyring"
    );
    secret(output.stdout)
}

#[cfg(test)]
mod tests;
