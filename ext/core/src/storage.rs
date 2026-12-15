//! Atomic versioned JSON persistence under a state directory.
//!
//! Writes go to a sibling temp file, are `fsync`ed, then renamed over the
//! destination, so a crash mid-write can never leave a torn save. Callers
//! pass the state directory explicitly — this crate never guesses paths.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};
use thiserror::Error;

/// Current on-disk schema version for every state file.
/// V1 is a clean break: legacy `localStorage` saves are not imported.
pub const SCHEMA_VERSION: u32 = 1;

/// Serde default for `schema_version` fields.
#[must_use]
pub fn schema_version() -> u32 {
    SCHEMA_VERSION
}

/// State persistence failures.
#[derive(Debug, Error)]
pub enum StorageError {
    /// Store/file name was empty or contained path separators.
    #[error("invalid store name: {0:?}")]
    InvalidName(String),
    /// Filesystem failure while reading/writing.
    #[error("storage io error at {path}: {source}")]
    Io {
        /// File or directory involved.
        path: PathBuf,
        /// OS error.
        #[source]
        source: std::io::Error,
    },
    /// Existing file did not parse as the expected JSON shape.
    #[error("storage json error at {path}: {source}")]
    Json {
        /// File that failed to parse.
        path: PathBuf,
        /// Serde error.
        #[source]
        source: serde_json::Error,
    },
}

/// Result alias for storage operations.
pub type StorageResult<T> = Result<T, StorageError>;

/// A directory of `<name>.json` state files.
#[derive(Debug, Clone)]
pub struct JsonStore {
    dir: PathBuf,
}

impl JsonStore {
    /// Store rooted at `dir` (created lazily on first save).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The store directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Default dev state dir: `$RYZA_DATA_DIR` if set, else `./.ryza-data/state`.
    /// Production wiring passes NSH `data_dir()/state` instead.
    #[must_use]
    pub fn default_dir() -> PathBuf {
        Self::default_dir_from(std::env::var("RYZA_DATA_DIR").ok().as_deref())
    }

    /// Pure form of [`JsonStore::default_dir`] for testing.
    pub fn default_dir_from(env_value: Option<&str>) -> PathBuf {
        match env_value.map(str::trim) {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => PathBuf::from(".ryza-data").join("state"),
        }
    }

    fn file_for(&self, name: &str) -> StorageResult<PathBuf> {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(StorageError::InvalidName(name.to_owned()));
        }
        Ok(self.dir.join(format!("{name}.json")))
    }

    /// Atomically persists `value` as `<name>.json`.
    pub fn save<T: Serialize>(&self, name: &str, value: &T) -> StorageResult<()> {
        let path = self.file_for(name)?;
        self.save_to(&path, value)
    }

    /// Atomically persists `value` to an explicit path (same temp+rename).
    pub fn save_to<T: Serialize>(&self, path: &Path, value: &T) -> StorageResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| StorageError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let json = serde_json::to_string_pretty(value).map_err(|source| StorageError::Json {
            path: path.to_path_buf(),
            source,
        })?;
        let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if let Err(source) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(StorageError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
        // Best-effort directory fsync so the rename itself survives a crash
        // (unsupported on some platforms; the file data is already synced).
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            if let Ok(dir_file) = std::fs::File::open(parent) {
                let _ = dir_file.sync_all();
            }
        }
        Ok(())
    }

    /// Loads `<name>.json`; a missing file is `Ok(None)`, not an error.
    pub fn load<T: DeserializeOwned>(&self, name: &str) -> StorageResult<Option<T>> {
        let path = self.file_for(name)?;
        self.load_from(&path)
    }

    /// Loads an explicit path; missing file is `Ok(None)`.
    pub fn load_from<T: DeserializeOwned>(&self, path: &Path) -> StorageResult<Option<T>> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                serde_json::from_str(&text)
                    .map(Some)
                    .map_err(|source| StorageError::Json {
                        path: path.to_path_buf(),
                        source,
                    })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(StorageError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Removes `<name>.json` if present.
    pub fn remove(&self, name: &str) -> StorageResult<()> {
        let path = self.file_for(name)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(StorageError::Io { path, source }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Fixture {
        count: u32,
        label: String,
    }

    #[test]
    fn save_then_load_roundtrips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        let value = Fixture {
            count: 7,
            label: "ryza".to_owned(),
        };
        store.save("game", &value).expect("save");
        let loaded: Fixture = store.load("game").expect("load").expect("present");
        assert_eq!(loaded, value);
    }

    #[test]
    fn load_missing_file_returns_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        let loaded: Option<Fixture> = store.load("absent").expect("load");
        assert_eq!(loaded, None);
    }

    #[test]
    fn load_corrupt_json_reports_json_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("game.json"), "{not json").expect("seed corrupt");
        let store = JsonStore::new(dir.path());
        let result = store.load::<Fixture>("game");
        assert!(matches!(result, Err(StorageError::Json { .. })));
    }

    #[test]
    fn save_rejects_names_with_path_separators() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        let value = Fixture {
            count: 1,
            label: "x".to_owned(),
        };
        assert!(matches!(
            store.save("../escape", &value),
            Err(StorageError::InvalidName(_))
        ));
    }

    #[test]
    fn save_overwrites_previous_value_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        store
            .save(
                "game",
                &Fixture {
                    count: 1,
                    label: "first".to_owned(),
                },
            )
            .expect("first save");
        store
            .save(
                "game",
                &Fixture {
                    count: 2,
                    label: "second".to_owned(),
                },
            )
            .expect("second save");
        let loaded: Fixture = store.load("game").expect("load").expect("present");
        assert_eq!(loaded.count, 2);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    #[test]
    fn default_dir_prefers_env_override() {
        assert_eq!(
            JsonStore::default_dir_from(Some(" /tmp/ryza ")),
            PathBuf::from("/tmp/ryza")
        );
        assert_eq!(
            JsonStore::default_dir_from(None),
            PathBuf::from(".ryza-data/state")
        );
        assert_eq!(
            JsonStore::default_dir_from(Some("  ")),
            PathBuf::from(".ryza-data/state")
        );
    }
}
