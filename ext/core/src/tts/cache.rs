//! SHA-256 disk cache for synthesized TTS audio.
//!
//! Cache keys hash `(provider, voice_id, emotion_params, normalized_text)`
//! with length-prefixed fields so distinct tuples can never collide by
//! concatenation. Entries live in `cache_dir()/voice/<digest>.audio`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

use sha2::{Digest, Sha256};
use thiserror::Error;

/// Subdirectory under `cache_dir()` that holds synthesized clips.
pub const VOICE_CACHE_DIR: &str = "voice";

/// Voice cache failures.
#[derive(Debug, Error)]
pub enum VoiceCacheError {
    /// Filesystem failure while reading or writing the cache.
    #[error("voice cache io error at {path}: {source}")]
    Io {
        /// File or directory involved.
        path: PathBuf,
        /// OS error.
        #[source]
        source: std::io::Error,
    },
}

/// Result alias for voice cache operations.
pub type VoiceCacheResult<T> = Result<T, VoiceCacheError>;

/// Normalizes TTS text before hashing: trims ends and collapses every
/// whitespace run to a single space.
#[must_use]
pub fn normalize_text(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    normalized
}

/// Tuple hashed into a deterministic SHA-256 cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VoiceCacheKey {
    /// TTS provider id (for example `openai`, `qwen`, `fish`).
    pub provider: String,
    /// Resolved voice id, preset name, or cloned voice id.
    pub voice_id: String,
    /// Canonical serialization of the emotion/style parameters.
    pub emotion_params: String,
    /// Normalized spoken text.
    pub text: String,
}

impl VoiceCacheKey {
    /// Builds a key from borrowed parts, trimming metadata and normalizing
    /// the spoken text.
    #[must_use]
    pub fn new(provider: &str, voice_id: &str, emotion_params: &str, text: &str) -> Self {
        Self {
            provider: provider.trim().to_owned(),
            voice_id: voice_id.trim().to_owned(),
            emotion_params: emotion_params.trim().to_owned(),
            text: normalize_text(text),
        }
    }

    /// Deterministic SHA-256 digest as lowercase hexadecimal.
    #[must_use]
    pub fn digest_hex(&self) -> String {
        let mut hasher = Sha256::new();
        update_field(&mut hasher, self.provider.as_bytes());
        update_field(&mut hasher, self.voice_id.as_bytes());
        update_field(&mut hasher, self.emotion_params.as_bytes());
        update_field(&mut hasher, self.text.as_bytes());
        format!("{:x}", hasher.finalize())
    }
}

fn update_field(hasher: &mut Sha256, bytes: &[u8]) {
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(length.to_be_bytes());
    hasher.update(bytes);
}

/// Aggregate size of the on-disk voice cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VoiceCacheStats {
    /// Number of cached `*.audio` entries.
    pub entry_count: u64,
    /// Total bytes of those entries.
    pub total_bytes: u64,
}

fn is_audio_entry(entry: &std::fs::DirEntry) -> bool {
    entry.file_name().to_string_lossy().ends_with(".audio")
}

/// Disk cache rooted at `cache_dir()/voice/`.
#[derive(Debug, Clone)]
pub struct VoiceCache {
    dir: PathBuf,
}

impl VoiceCache {
    /// Creates a cache handle rooted at `cache_dir()/voice`.
    #[must_use]
    pub fn new(cache_dir: impl AsRef<Path>) -> Self {
        Self {
            dir: cache_dir.as_ref().join(VOICE_CACHE_DIR),
        }
    }

    /// The cache directory (`cache_dir()/voice`).
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path for a precomputed digest.
    #[must_use]
    pub fn path_for_digest(&self, digest: &str) -> PathBuf {
        self.dir.join(format!("{digest}.audio"))
    }

    /// Path for a cache key.
    #[must_use]
    pub fn path_for(&self, key: &VoiceCacheKey) -> PathBuf {
        self.path_for_digest(&key.digest_hex())
    }

    /// Loads cached audio bytes by hex digest; `Ok(None)` on a miss.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when the file exists but cannot be read.
    pub fn get_digest(&self, digest: &str) -> VoiceCacheResult<Option<Vec<u8>>> {
        let path = self.path_for_digest(digest);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(VoiceCacheError::Io { path, source }),
        }
    }

    /// True when an entry exists for hex `digest`.
    #[must_use]
    pub fn contains_digest(&self, digest: &str) -> bool {
        self.path_for_digest(digest).is_file()
    }

    /// The hex digests of every cached entry; empty when the directory cannot
    /// be read.
    #[must_use]
    pub fn digests(&self) -> HashSet<String> {
        std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(is_audio_entry)
            .filter_map(|entry| Some(entry.path().file_stem()?.to_str()?.to_owned()))
            .collect()
    }

    /// Loads cached audio bytes; `Ok(None)` on a miss.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when the file exists but cannot be read.
    pub fn get(&self, key: &VoiceCacheKey) -> VoiceCacheResult<Option<Vec<u8>>> {
        self.get_digest(&key.digest_hex())
    }

    /// True when an entry exists for `key`.
    #[must_use]
    pub fn contains(&self, key: &VoiceCacheKey) -> bool {
        self.contains_digest(&key.digest_hex())
    }

    /// Stores audio bytes atomically under `key` (creating the directory on
    /// first write).
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when creating the directory or writing
    /// the temporary/final file fails.
    pub fn put(&self, key: &VoiceCacheKey, audio: &[u8]) -> VoiceCacheResult<()> {
        std::fs::create_dir_all(&self.dir).map_err(|source| VoiceCacheError::Io {
            path: self.dir.clone(),
            source,
        })?;
        let digest = key.digest_hex();
        let path = self.path_for_digest(&digest);
        let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self
            .dir
            .join(format!(".{digest}.tmp-{}-{seq}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            std::fs::write(&tmp, audio)?;
            std::fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if let Err(source) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(VoiceCacheError::Io { path, source });
        }
        Ok(())
    }

    /// Removes an entry, returning `true` when one existed.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when the file exists but cannot be
    /// removed.
    pub fn remove(&self, key: &VoiceCacheKey) -> VoiceCacheResult<bool> {
        self.remove_digest(&key.digest_hex())
    }

    /// Removes the entry for hex `digest`, returning `true` when one existed.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when the file exists but cannot be
    /// removed.
    pub fn remove_digest(&self, digest: &str) -> VoiceCacheResult<bool> {
        let path = self.path_for_digest(digest);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(VoiceCacheError::Io { path, source }),
        }
    }

    /// Counts cached `*.audio` entries and sums their sizes. A missing cache
    /// directory reports `0` entries and `0` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when the cache directory or an entry
    /// cannot be read.
    pub fn stats(&self) -> VoiceCacheResult<VoiceCacheStats> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(VoiceCacheStats::default());
            }
            Err(source) => {
                return Err(VoiceCacheError::Io {
                    path: self.dir.clone(),
                    source,
                });
            }
        };
        let mut stats = VoiceCacheStats::default();
        for entry in entries {
            let entry = entry.map_err(|source| VoiceCacheError::Io {
                path: self.dir.clone(),
                source,
            })?;
            if !is_audio_entry(&entry) {
                continue;
            }
            let path = entry.path();
            let metadata = entry
                .metadata()
                .map_err(|source| VoiceCacheError::Io { path, source })?;
            if metadata.is_file() {
                stats.entry_count += 1;
                stats.total_bytes += metadata.len();
            }
        }
        Ok(stats)
    }

    /// Deletes every cached `*.audio` entry and returns how many files were
    /// removed. A missing cache directory removes `0` files.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when the cache directory or an entry
    /// cannot be read, or an entry cannot be removed.
    pub fn clear(&self) -> VoiceCacheResult<u64> {
        self.retain(|_| false)
    }

    /// Deletes the cached `*.audio` entries whose hex digest `keep` rejects and
    /// returns how many files were removed.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceCacheError::Io`] when the cache directory or an entry
    /// cannot be read, or an entry cannot be removed.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) -> VoiceCacheResult<u64> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(source) => {
                return Err(VoiceCacheError::Io {
                    path: self.dir.clone(),
                    source,
                });
            }
        };
        let mut removed = 0_u64;
        for entry in entries {
            let entry = entry.map_err(|source| VoiceCacheError::Io {
                path: self.dir.clone(),
                source,
            })?;
            if !is_audio_entry(&entry) {
                continue;
            }
            let path = entry.path();
            if path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(&keep)
            {
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => return Err(VoiceCacheError::Io { path, source }),
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_text_trims_and_collapses_whitespace() {
        assert_eq!(normalize_text("  hello \t\n  world  "), "hello world");
        assert_eq!(normalize_text("   "), "");
        assert_eq!(normalize_text(" línea\núnica "), "línea única");
    }

    #[test]
    fn cache_key_digest_is_deterministic_sha256_hex() {
        let first = VoiceCacheKey::new("openai", "Chloe", "happy|ja", "  Hello   there ");
        let second = VoiceCacheKey::new("openai", "Chloe", "happy|ja", "Hello there");
        let digest = first.digest_hex();
        assert_eq!(digest, second.digest_hex());
        assert_eq!(digest.len(), 64, "SHA-256 hex digest is 64 chars");
        assert!(digest.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn cache_key_changes_for_every_input_component() {
        let base = VoiceCacheKey::new("openai", "Chloe", "happy|ja", "Hello");
        let variants = [
            VoiceCacheKey::new("qwen", "Chloe", "happy|ja", "Hello"),
            VoiceCacheKey::new("openai", "Serena", "happy|ja", "Hello"),
            VoiceCacheKey::new("openai", "Chloe", "sad|ja", "Hello"),
            VoiceCacheKey::new("openai", "Chloe", "happy|ja", "Hello!"),
        ];
        for variant in variants {
            assert_ne!(base.digest_hex(), variant.digest_hex());
        }
    }

    #[test]
    fn cache_key_length_prefixes_avoid_field_boundary_collisions() {
        let first = VoiceCacheKey::new("a", "bc", "", "text");
        let second = VoiceCacheKey::new("ab", "c", "", "text");
        assert_ne!(first.digest_hex(), second.digest_hex());
    }

    #[test]
    fn cache_disk_hit_and_miss_under_tempdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = VoiceCache::new(dir.path());
        assert_eq!(cache.dir(), dir.path().join("voice"));

        let key = VoiceCacheKey::new("openai", "Chloe", "happy|en", "Good morning!");
        let other = VoiceCacheKey::new("openai", "Chloe", "sad|en", "Good morning!");

        assert_eq!(cache.get(&key).expect("miss read"), None);
        assert!(!cache.contains(&key));

        cache.put(&key, b"wav-bytes").expect("put");
        assert!(cache.contains(&key));
        assert_eq!(
            cache.get(&key).expect("hit read"),
            Some(b"wav-bytes".to_vec())
        );
        assert!(
            cache.path_for(&key).is_file(),
            "entry lives under cache_dir/voice/<digest>.audio"
        );
        assert_eq!(cache.get(&other).expect("other miss"), None);

        cache.put(&key, b"replacement").expect("overwrite");
        assert_eq!(
            cache.get(&key).expect("overwritten read"),
            Some(b"replacement".to_vec())
        );

        assert!(cache.remove(&key).expect("remove"));
        assert!(!cache.remove(&key).expect("remove missing"));
        assert_eq!(cache.get(&key).expect("removed read"), None);
    }

    #[test]
    fn put_creates_voice_directory_lazily() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("deep/cache");
        let cache = VoiceCache::new(&nested);
        assert!(!cache.dir().exists());
        let key = VoiceCacheKey::new("qwen", "Cherry", "", "hi");
        cache.put(&key, b"audio").expect("put");
        assert!(cache.dir().is_dir());
        assert_eq!(cache.get(&key).expect("get"), Some(b"audio".to_vec()));
    }
}
