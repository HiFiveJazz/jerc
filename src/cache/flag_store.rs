//! Small durable queue for idempotent colored flag assignments.
use super::*;
use crate::model::FlagColor;

pub(crate) const MAX_FLAG_INTENTS: usize = 64;
const MAX_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FlagIntent {
    pub mailbox: String,
    pub identity: CacheIdentity,
    pub ids: Vec<MessageId>,
    pub color: Option<FlagColor>,
}

impl FlagIntent {
    fn valid(&self) -> bool {
        !self.mailbox.is_empty()
            && self.mailbox.len() <= 512
            && self.identity.is_valid()
            && !self.ids.is_empty()
            && self.ids.len() <= 128
            && self
                .ids
                .iter()
                .all(|id| id.0.len() <= 512 && self.identity.accepts(id))
    }
}

pub(crate) struct FlagStore {
    path: PathBuf,
    readable: bool,
}

impl FlagStore {
    pub(crate) fn open(account: &AccountConfig) -> (Option<Self>, Vec<FlagIntent>) {
        if std::env::var_os("JERC_DISABLE_CACHE").is_some()
            || !supports_mailbox_cache(&account.source)
        {
            return (None, Vec::new());
        }
        let Some(dir) = dirs::cache_dir() else {
            return (None, Vec::new());
        };
        let path = dir
            .join("jerc/mail-index")
            .join(format!("{}.flags.json", account_cache_stem(account)));
        let (store, entries) = Self::open_path(path);
        (Some(store), entries)
    }

    pub(crate) fn open_path(path: PathBuf) -> (Self, Vec<FlagIntent>) {
        let mut store = Self {
            path,
            readable: true,
        };
        let entries = match store.read() {
            Ok(entries) => entries,
            Err(_) => {
                store.readable = false;
                Vec::new()
            }
        };
        (store, entries)
    }

    fn read(&self) -> std::io::Result<Vec<FlagIntent>> {
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        if !metadata.file_type().is_file() || metadata.len() > MAX_BYTES {
            return Err(std::io::Error::other("invalid flag journal file"));
        }
        let mut bytes = Vec::new();
        File::open(&self.path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(std::io::Error::other("flag journal exceeds size limit"));
        }
        let entries: Vec<FlagIntent> =
            serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
        if entries.len() > MAX_FLAG_INTENTS || !entries.iter().all(FlagIntent::valid) {
            return Err(std::io::Error::other("invalid flag journal"));
        }
        Ok(entries)
    }

    pub(crate) fn save(&self, entries: &[FlagIntent]) -> std::io::Result<()> {
        if !self.readable {
            return Err(std::io::Error::other(
                "flag journal needs recovery (not overwritten)",
            ));
        }
        if entries.len() > MAX_FLAG_INTENTS || !entries.iter().all(FlagIntent::valid) {
            return Err(std::io::Error::other("invalid flag identity or queue full"));
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| std::io::Error::other("no flag journal directory"))?;
        fs::create_dir_all(parent)?;
        secure_private_dir(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        write_json_buffered(&mut tmp, &entries)?;
        if tmp.as_file().metadata()?.len() > MAX_BYTES {
            return Err(std::io::Error::other("flag journal exceeds size limit"));
        }
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path).map_err(|error| error.error)?;
        #[cfg(unix)]
        let _ = File::open(parent).and_then(|dir| dir.sync_all());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_intents_survive_restart_and_clear() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("flags.json");
        let (store, entries) = FlagStore::open_path(path.clone());
        assert!(entries.is_empty());
        let intent = FlagIntent {
            mailbox: "INBOX".into(),
            identity: CacheIdentity::Imap(42),
            ids: vec![MessageId("imap-uid:42:1".into())],
            color: Some(FlagColor::Orange),
        };
        store.save(std::slice::from_ref(&intent)).unwrap();
        let (restored, entries) = FlagStore::open_path(path.clone());
        assert_eq!(entries, vec![intent]);
        restored.save(&[]).unwrap();
        assert!(FlagStore::open_path(path).1.is_empty());
    }

    #[test]
    fn corrupt_journal_is_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("flags.json");
        fs::write(&path, b"invalid").unwrap();
        let (store, _) = FlagStore::open_path(path.clone());
        assert!(store.save(&[]).is_err());
        assert_eq!(fs::read(path).unwrap(), b"invalid");
    }
}
