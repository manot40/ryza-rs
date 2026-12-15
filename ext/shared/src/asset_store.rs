//! Read-only game-asset lookup.
//!
//! Dev/Desktop reads from the filesystem ([`FsAssetStore`], override dir
//! first for user-imported `.crf` outfits); Android release reads APK
//! entries in place. Assets are never embedded via `include_bytes!`/
//! `assets!()` nor unpacked on first boot — the pack is 633 MB.

use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Errors from asset lookup. Library consumers match on these; the
/// `xtask` binary maps them into `anyhow` context strings.
#[derive(Debug, Error)]
pub enum AssetError {
    /// Relative path was absolute, empty, or contained `..`.
    #[error("invalid asset path: {0:?}")]
    InvalidPath(String),
    /// No asset at that relative path in any layer.
    #[error("asset not found: {0}")]
    NotFound(String),
    /// Underlying I/O failure.
    #[error("asset io error at {path}: {source}")]
    Io {
        /// File that failed.
        path: PathBuf,
        /// OS error.
        #[source]
        source: std::io::Error,
    },
    /// Feature exists in the API but is not wired on this build.
    #[error("asset store unavailable on this build: {0}")]
    Unsupported(&'static str),
}

/// Result alias for asset operations.
pub type AssetResult<T> = Result<T, AssetError>;

/// Read-only asset locator. Implementations must be safe to share across
/// threads (`Send + Sync`) because audio/render threads read concurrently.
pub trait AssetStore: Send + Sync {
    /// Reads the whole asset into memory. Assets are opened per call;
    /// hot paths (Spine atlases) cache the decoded result themselves.
    fn read(&self, rel: &str) -> AssetResult<Vec<u8>>;

    /// True when `rel` resolves to an existing file in some layer.
    fn exists(&self, rel: &str) -> bool {
        self.resolve(rel).is_ok_and(|path| path.is_file())
    }

    /// Resolves `rel` to a concrete path in the first layer containing it.
    fn resolve(&self, rel: &str) -> AssetResult<PathBuf>;
}

/// Validates that `rel` is a relative path without `..`/root components.
fn validate_rel(rel: &str) -> AssetResult<&Path> {
    let path = Path::new(rel);
    let invalid = || AssetError::InvalidPath(rel.to_owned());
    if rel.trim().is_empty() {
        return Err(invalid());
    }
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            _ => return Err(invalid()),
        }
    }
    Ok(path)
}

/// Filesystem-backed store with an optional override layer on top.
#[derive(Debug, Clone)]
pub struct FsAssetStore {
    base: PathBuf,
    override_dir: Option<PathBuf>,
}

impl FsAssetStore {
    /// Store rooted at `base` (e.g. `./.assets`).
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Self {
            base: base.into(),
            override_dir: None,
        }
    }

    /// Adds (or replaces) the override layer checked before `base`.
    pub fn with_override(mut self, override_dir: impl Into<PathBuf>) -> Self {
        self.override_dir = Some(override_dir.into());
        self
    }

    /// The base root.
    #[must_use]
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Discovers the dev assets directory: `$RYZA_ASSETS_DIR`, else
    /// `./.assets` when present, else `assets/` beside the executable.
    #[must_use]
    pub fn discover() -> PathBuf {
        if let Ok(dir) = std::env::var("RYZA_ASSETS_DIR")
            && !dir.trim().is_empty()
        {
            return PathBuf::from(dir);
        }
        let cwd_assets = PathBuf::from(".assets");
        if cwd_assets.is_dir() {
            return cwd_assets;
        }
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("assets")))
            .unwrap_or(cwd_assets)
    }

    fn in_layer(&self, layer: &Path, rel: &Path) -> PathBuf {
        layer.join(rel)
    }
}

impl AssetStore for FsAssetStore {
    fn read(&self, rel: &str) -> AssetResult<Vec<u8>> {
        let path = self.resolve(rel)?;
        std::fs::read(&path).map_err(|source| AssetError::Io { path, source })
    }

    fn resolve(&self, rel: &str) -> AssetResult<PathBuf> {
        let rel_path = validate_rel(rel)?;
        if let Some(override_dir) = &self.override_dir {
            let candidate = self.in_layer(override_dir, rel_path);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        let candidate = self.in_layer(&self.base, rel_path);
        if candidate.is_file() {
            return Ok(candidate);
        }
        Err(AssetError::NotFound(rel.to_owned()))
    }
}

/// Android release store: reads `ryza/<rel>` directly from the APK via
/// `AAssetManager` (ZIP-`Stored`, zero extraction). JNI wiring is
/// pending an Android target to compile-check against.
#[cfg(feature = "android-apk")]
#[derive(Debug, Clone, Copy, Default)]
pub struct AndroidApkAssetStore;

#[cfg(feature = "android-apk")]
impl AssetStore for AndroidApkAssetStore {
    fn read(&self, _rel: &str) -> AssetResult<Vec<u8>> {
        Err(AssetError::Unsupported(
            "AndroidApkAssetStore JNI wiring is not implemented yet",
        ))
    }

    fn resolve(&self, _rel: &str) -> AssetResult<PathBuf> {
        Err(AssetError::Unsupported(
            "AndroidApkAssetStore has no filesystem paths",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create fixture dirs");
        }
        std::fs::write(&path, bytes).expect("write fixture");
    }

    #[test]
    fn fs_store_reads_asset_from_base_layer() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_file(dir.path(), "spine/ryza.json", b"{}");
        let store = FsAssetStore::new(dir.path());
        assert_eq!(store.read("spine/ryza.json").expect("read"), b"{}");
        assert!(store.exists("spine/ryza.json"));
    }

    #[test]
    fn fs_store_prefers_override_layer() {
        let base = tempfile::tempdir().expect("base tempdir");
        let over = tempfile::tempdir().expect("override tempdir");
        write_file(base.path(), "a.txt", b"base");
        write_file(over.path(), "a.txt", b"override");
        let store = FsAssetStore::new(base.path()).with_override(over.path());
        assert_eq!(store.read("a.txt").expect("read"), b"override");
    }

    #[test]
    fn fs_store_falls_back_to_base_when_override_missing() {
        let base = tempfile::tempdir().expect("base tempdir");
        let over = tempfile::tempdir().expect("override tempdir");
        write_file(base.path(), "a.txt", b"base");
        let store = FsAssetStore::new(base.path()).with_override(over.path());
        assert_eq!(store.read("a.txt").expect("read"), b"base");
    }

    #[test]
    fn fs_store_rejects_parent_and_absolute_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FsAssetStore::new(dir.path());
        assert!(matches!(
            store.read("../secret.txt"),
            Err(AssetError::InvalidPath(_))
        ));
        assert!(matches!(
            store.read("/etc/passwd"),
            Err(AssetError::InvalidPath(_))
        ));
        assert!(matches!(store.read(""), Err(AssetError::InvalidPath(_))));
    }

    #[test]
    fn fs_store_reports_missing_asset_as_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FsAssetStore::new(dir.path());
        assert!(matches!(
            store.read("nope/missing.png"),
            Err(AssetError::NotFound(_))
        ));
        assert!(!store.exists("nope/missing.png"));
    }
}
