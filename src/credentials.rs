//! Read generated password files without shell execution or credentials in TOML.
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::Path;

pub(crate) fn private_file_credential(command: &str) -> Result<Option<String>> {
    let Some(filename) = command.strip_prefix("@file:") else {
        return Ok(None);
    };
    let path = Path::new(filename);
    if !path.is_absolute() {
        bail!("credential file path must be absolute");
    }
    let meta = fs::symlink_metadata(path).context("opening private credential file")?;
    if !meta.file_type().is_file() {
        bail!("credential path must be a regular file, not a symlink");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            bail!("credential file must be owner-only (chmod 600)");
        }
    }
    if meta.len() > 16 * 1024 {
        bail!("credential file exceeds maximum supported size");
    }
    let data = fs::read_to_string(path).context("reading private credential file")?;
    let secret = data.trim_end_matches(['\n', '\r']).to_owned();
    if secret.is_empty() {
        return Err(anyhow!("credential file is empty"));
    }
    Ok(Some(secret))
}

#[cfg(test)]
mod tests;
