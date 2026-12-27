//! Application-owned storage roots. Keep directory selection in one place;
//! individual stores still enforce their own private/atomic write policies.
use std::path::PathBuf;

/// User-editable configuration (config.toml, keymap.toml, themes).
pub(crate) fn config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|root| root.join("jerc"))
}

/// Regenerable metadata and previews. Some existing cache journals contain
/// pending mutations; do not delete these until a dedicated migration exists.
pub(crate) fn cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|root| root.join("jerc"))
}

/// Persistent, machine-local user data (drafts, outbox, contacts, undo).
pub(crate) fn data_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|root| root.join("jerc"))
}
