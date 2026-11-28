//! Disk-backed original MIME storage and bounded pruning.
use super::*;
use std::sync::OnceLock;

// An upper bound, not a per-file index. Replacements are conservatively
// charged at their full size. Periodic rescans account for other processes.
const RAW_PRUNE_AFTER_WRITES: usize = 8;
const RAW_PRUNE_AFTER_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TRACKED_RAW_DIRS: usize = 64;

struct RawBudget {
    bytes: u64,
    writes: usize,
    added_bytes: u64,
    scanned: Instant,
}

impl RawBudget {
    fn needs_scan(&self, added: u64) -> bool {
        self.writes + 1 >= RAW_PRUNE_AFTER_WRITES
            || self.added_bytes.saturating_add(added) >= RAW_PRUNE_AFTER_BYTES
            || self.bytes.saturating_add(added) > MAX_RAW_CACHE_BYTES
            || self.scanned.elapsed() >= Duration::from_secs(30)
    }
}

type SharedRawBudget = Arc<Mutex<Option<RawBudget>>>;
static RAW_BUDGETS: OnceLock<Mutex<HashMap<PathBuf, SharedRawBudget>>> = OnceLock::new();

impl RawStore {
    pub(super) fn raw_path(
        &self,
        mailbox: &str,
        identity: &CacheIdentity,
        id: &MessageId,
    ) -> PathBuf {
        self.dir
            .join(format!("{}.eml", cache_message_key(mailbox, identity, id)))
    }

    /// Disk reads happen on a worker, never in the terminal render loop.
    pub(crate) fn read(
        &self,
        mailbox: &str,
        validity: &CacheIdentity,
        id: &MessageId,
    ) -> Option<Vec<u8>> {
        if !validity.accepts(id) {
            return None;
        }
        let path = self.raw_path(mailbox, validity, id);
        let path = if fs::symlink_metadata(&path).is_ok() {
            path
        } else {
            let legacy = legacy_jmap_message_key(mailbox, validity, id)?;
            self.dir.join(format!("{legacy}.eml"))
        };
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.file_type().is_file() || metadata.len() > MAX_RAW_CACHE_FILE_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(MAX_RAW_CACHE_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (!bytes.is_empty() && bytes.len() as u64 <= MAX_RAW_CACHE_FILE_BYTES).then_some(bytes)
    }

    /// Large messages remain available through IMAP but aren't stored twice.
    /// Atomic replacement prevents partial/corrupt cache entries on crashes.
    pub(crate) fn write(
        &self,
        mailbox: &str,
        validity: &CacheIdentity,
        id: &MessageId,
        raw: &[u8],
    ) -> std::io::Result<()> {
        if !validity.accepts(id) {
            return Err(std::io::Error::other("raw MIME cache identity mismatch"));
        }
        if raw.is_empty() || raw.len() as u64 > MAX_RAW_CACHE_FILE_BYTES {
            return Ok(());
        }
        let path = self.raw_path(mailbox, validity, id);
        if identical_raw(&path, raw) {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        secure_private_dir(&self.dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        tmp.write_all(raw)?;
        tmp.flush()?;
        tmp.persist(path).map_err(|error| error.error)?;
        self.prune_after_write(raw.len() as u64)
    }

    fn prune_after_write(&self, added: u64) -> std::io::Result<()> {
        let budgets = RAW_BUDGETS.get_or_init(|| Mutex::new(HashMap::new()));
        let state = {
            let Ok(mut budgets) = budgets.lock() else {
                return self.prune().map(|_| ());
            };
            // Bound process-wide bookkeeping even when accounts are reloaded.
            if budgets.len() >= MAX_TRACKED_RAW_DIRS && !budgets.contains_key(&self.dir) {
                budgets.clear();
            }
            Arc::clone(budgets.entry(self.dir.clone()).or_default())
        };
        // Only serialize pruning for this account, never for unrelated servers.
        let Ok(mut state) = state.lock() else {
            return self.prune().map(|_| ());
        };
        if let Some(budget) = state.as_mut()
            && !budget.needs_scan(added)
        {
            budget.bytes = budget.bytes.saturating_add(added);
            budget.added_bytes = budget.added_bytes.saturating_add(added);
            budget.writes += 1;
            return Ok(());
        }
        *state = None;
        let start = Instant::now();
        let result = self.prune();
        crate::perf::record("cache_raw_prune", None, start.elapsed(), result.is_ok());
        let bytes = result?;
        *state = Some(RawBudget {
            bytes,
            writes: 0,
            added_bytes: 0,
            scanned: Instant::now(),
        });
        Ok(())
    }

    fn prune(&self) -> std::io::Result<u64> {
        let mut files = Vec::new();
        let mut total = 0u64;
        for entry in fs::read_dir(&self.dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension() != Some(std::ffi::OsStr::new("eml")) {
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.file_type().is_file() {
                continue;
            }
            total = total.saturating_add(metadata.len());
            files.push((
                path,
                metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
                metadata.len(),
            ));
        }
        if total > MAX_RAW_CACHE_BYTES {
            files.sort_by_key(|(_, modified, _)| *modified);
            for (path, _, size) in files {
                if total <= MAX_RAW_CACHE_BYTES {
                    break;
                }
                if fs::remove_file(path).is_ok() {
                    total = total.saturating_sub(size);
                }
            }
        }
        Ok(total)
    }
}

/// A repeated immutable MIME write should not replace the same file or scan
/// the raw cache again. Compare regular files in bounded chunks.
fn identical_raw(path: &Path, raw: &[u8]) -> bool {
    if !fs::symlink_metadata(path)
        .is_ok_and(|m| m.file_type().is_file() && m.len() == raw.len() as u64)
    {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buffer = [0u8; 16 * 1024];
    for chunk in raw.chunks(buffer.len()) {
        if file.read_exact(&mut buffer[..chunk.len()]).is_err() || &buffer[..chunk.len()] != chunk {
            return false;
        }
    }
    // A concurrent replacement must not be mistaken for an equal longer file.
    file.read(&mut buffer[..1]).is_ok_and(|n| n == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_prune_budget_batches_small_writes_but_rescans_near_cap() {
        let mut budget = RawBudget {
            bytes: 1024,
            writes: 0,
            added_bytes: 0,
            scanned: Instant::now(),
        };
        assert!(!budget.needs_scan(1024));
        budget.writes = RAW_PRUNE_AFTER_WRITES - 1;
        assert!(budget.needs_scan(1024));
        budget.writes = 0;
        budget.bytes = MAX_RAW_CACHE_BYTES;
        assert!(budget.needs_scan(1));
        budget.bytes = 1024;
        assert!(budget.needs_scan(RAW_PRUNE_AFTER_BYTES));
    }
}
