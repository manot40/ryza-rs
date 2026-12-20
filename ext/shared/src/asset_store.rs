//! Read-only game-asset lookup.
//!
//! Dev/Desktop reads from the filesystem ([`FsAssetStore`], override dir
//! first for user-imported `.crf` outfits); Android release reads APK
//! entries in place. Assets are never embedded via `include_bytes!`/
//! `assets!()` nor unpacked on first boot — the pack is 633 MB.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use thiserror::Error;
use zip::{CompressionMethod, ZipArchive};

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

/// Default Android application ID (matches `nsh.json` `"id"`).
#[cfg(any(target_os = "android", test))]
const DEFAULT_ANDROID_PACKAGE: &str = "dev.manot40.ryzaai";

/// Extracts the Android package name from `/proc/self/cmdline`.
///
/// Zygote sets `argv[0]` to `<package>` or `<package>:<process>` followed by NULs.
#[cfg(any(target_os = "android", test))]
fn parse_android_package_from_cmdline(cmdline: &str) -> Option<&str> {
    let first = cmdline.split('\0').next()?;
    let pkg = first.split(':').next()?.trim();
    if pkg.is_empty() || pkg.contains('/') || pkg.contains('\\') || pkg.contains("..") {
        return None;
    }
    Some(pkg)
}

/// Candidate side-loaded asset directories on Android, in preference order.
///
/// Internal app `files/assets` (pushed via `run-as` in `push-assets-android`)
/// is checked first because Android 11+ FUSE can deny `shell`-created dirs
/// under `/sdcard/Android/data/<pkg>`.
#[cfg(any(target_os = "android", test))]
fn android_asset_candidates(package: &str) -> [PathBuf; 4] {
    [
        PathBuf::from(format!("/data/user/0/{package}/files/assets")),
        PathBuf::from(format!("/data/data/{package}/files/assets")),
        PathBuf::from(format!("/sdcard/Android/data/{package}/files/assets")),
        PathBuf::from(format!(
            "/storage/emulated/0/Android/data/{package}/files/assets"
        )),
    ]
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
    /// `./.assets` when present, else on Android the app's side-loaded
    /// `files/assets` directory (external `Android/data/<pkg>/files/assets`
    /// first, then internal `files/assets`), else `assets/` beside the
    /// executable.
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
        #[cfg(target_os = "android")]
        {
            let cmdline = std::fs::read_to_string("/proc/self/cmdline").ok();
            let package = cmdline
                .as_deref()
                .and_then(parse_android_package_from_cmdline)
                .unwrap_or(DEFAULT_ANDROID_PACKAGE);
            let candidates = android_asset_candidates(package);
            if let Some(found) = candidates
                .iter()
                .find(|path| path.is_dir() && std::fs::read_dir(path).is_ok())
            {
                return found.clone();
            }
            return candidates[0].clone();
        }
        #[cfg(not(target_os = "android"))]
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

/// Reads ZIP-`Stored` (uncompressed) entries under a prefix (e.g.
/// `"assets/ryza/"`) directly from an Android APK without extraction or JNI.
///
/// The Central Directory is indexed once on open into an in-memory map of
/// `(data_offset, byte_len)` pairs, so concurrent reads across render and
/// audio threads issue direct positioned `pread`/`seek_read` calls with zero
/// locking and zero decompression overhead.
#[derive(Debug)]
pub struct ApkAssetStore {
    apk_path: PathBuf,
    file: File,
    entries: HashMap<String, (u64, u64)>,
}

impl ApkAssetStore {
    /// Standard entry prefix injected by `cargo xtask package --target android`.
    pub const APK_ASSET_PREFIX: &str = "assets/ryza/";

    /// Opens `apk_path` and indexes every `Stored` entry beneath `prefix`.
    ///
    /// # Errors
    /// Returns [`AssetError::Io`] if the APK cannot be opened or its ZIP
    /// Central Directory cannot be parsed.
    pub fn open(apk_path: impl Into<PathBuf>, prefix: &str) -> AssetResult<Self> {
        let apk_path = apk_path.into();
        let file = File::open(&apk_path).map_err(|source| AssetError::Io {
            path: apk_path.clone(),
            source,
        })?;
        let mut archive = ZipArchive::new(file).map_err(|err| AssetError::Io {
            path: apk_path.clone(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
        })?;
        let mut entries = HashMap::new();
        for idx in 0..archive.len() {
            let entry = archive.by_index_raw(idx).map_err(|err| AssetError::Io {
                path: apk_path.clone(),
                source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            })?;
            if entry.is_dir() || entry.compression() != CompressionMethod::Stored {
                continue;
            }
            let Some(rel) = entry.name().strip_prefix(prefix) else {
                continue;
            };
            if rel.is_empty() {
                continue;
            }
            entries.insert(rel.to_owned(), (entry.data_start(), entry.size()));
        }
        let file = archive.into_inner();
        Ok(Self {
            apk_path,
            file,
            entries,
        })
    }

    /// Number of indexed asset entries found under the prefix.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the APK contains no indexed assets under the prefix (e.g. a
    /// thin `nsh dev --target android` APK).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Discovers the running Android process's `base.apk` from `/proc/self/maps`
    /// and opens it if it contains bundled `assets/ryza/**` entries.
    #[cfg(target_os = "android")]
    #[must_use]
    pub fn open_current_process() -> Option<Self> {
        let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
        let apk_path = find_apk_path_in_maps(&maps)?;
        let store = Self::open(apk_path, Self::APK_ASSET_PREFIX).ok()?;
        (!store.is_empty()).then_some(store)
    }

    fn read_range(&self, offset: u64, len: u64) -> AssetResult<Vec<u8>> {
        let len = usize::try_from(len).map_err(|_| AssetError::Io {
            path: self.apk_path.clone(),
            source: std::io::Error::new(std::io::ErrorKind::FileTooLarge, "asset exceeds usize"),
        })?;
        let mut buf = vec![0u8; len];
        read_exact_at(&self.file, &mut buf, offset).map_err(|source| AssetError::Io {
            path: self.apk_path.clone(),
            source,
        })?;
        Ok(buf)
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF reading APK asset",
            ));
        }
        buf = &mut buf[n..];
        offset += n as u64;
    }
    Ok(())
}

/// Parses `/proc/self/maps` for the app's installed `.apk` path, preferring
/// `/data/app/.../base.apk`.
#[cfg(any(target_os = "android", test))]
fn find_apk_path_in_maps(maps: &str) -> Option<PathBuf> {
    let mut fallback: Option<&str> = None;
    for line in maps.lines() {
        let path = line.split_whitespace().last()?;
        if !path.starts_with('/') || !path.ends_with(".apk") {
            continue;
        }
        if path.starts_with("/data/app/") && path.ends_with("/base.apk") {
            return Some(PathBuf::from(path));
        }
        if fallback.is_none() && path.starts_with("/data/app/") {
            fallback = Some(path);
        }
    }
    fallback.map(PathBuf::from)
}

impl AssetStore for ApkAssetStore {
    fn read(&self, rel: &str) -> AssetResult<Vec<u8>> {
        let _ = validate_rel(rel)?;
        let &(offset, len) = self
            .entries
            .get(rel)
            .ok_or_else(|| AssetError::NotFound(rel.to_owned()))?;
        self.read_range(offset, len)
    }

    fn exists(&self, rel: &str) -> bool {
        validate_rel(rel).is_ok() && self.entries.contains_key(rel)
    }

    fn resolve(&self, _rel: &str) -> AssetResult<PathBuf> {
        Err(AssetError::Unsupported(
            "ApkAssetStore reads directly from base.apk without filesystem paths",
        ))
    }
}

/// Process-wide default asset store.
///
/// On Android, reads bundled `assets/ryza/**` entries straight from `base.apk`
/// when present (packaged release APK) and falls back to [`FsAssetStore`]
/// (`files/assets` side-loaded by `cargo xtask push-assets-android`) in dev
/// builds. On Desktop, reads from [`FsAssetStore::discover`].
#[must_use]
pub fn default_asset_store() -> Arc<dyn AssetStore> {
    static STORE: OnceLock<Arc<dyn AssetStore>> = OnceLock::new();
    Arc::clone(STORE.get_or_init(|| {
        #[cfg(target_os = "android")]
        {
            if let Ok(dir) = std::env::var("RYZA_ASSETS_DIR")
                && !dir.trim().is_empty()
            {
                return Arc::new(FsAssetStore::new(PathBuf::from(dir)));
            }
            if let Some(apk) = ApkAssetStore::open_current_process() {
                return Arc::new(apk);
            }
        }
        Arc::new(FsAssetStore::new(FsAssetStore::discover()))
    }))
}

/// Android release store: reads `ryza/<rel>` directly from the APK via
/// `AAssetManager` (ZIP-`Stored`, zero extraction). Superseded by
/// [`ApkAssetStore`] which reads `base.apk` directly without JNI.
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

    #[test]
    fn android_package_parser_handles_cmdline_variants() {
        assert_eq!(
            parse_android_package_from_cmdline("dev.manot40.ryzaai\0\0"),
            Some("dev.manot40.ryzaai")
        );
        assert_eq!(
            parse_android_package_from_cmdline("dev.manot40.ryzaai:bg\0"),
            Some("dev.manot40.ryzaai")
        );
        assert_eq!(parse_android_package_from_cmdline(""), None);
        assert_eq!(parse_android_package_from_cmdline("/system/bin/app"), None);
    }

    #[test]
    fn android_asset_candidates_prioritize_internal_files_dir() {
        let candidates = android_asset_candidates(DEFAULT_ANDROID_PACKAGE);
        assert_eq!(
            candidates[0],
            PathBuf::from("/data/user/0/dev.manot40.ryzaai/files/assets")
        );
        assert_eq!(
            candidates[2],
            PathBuf::from("/sdcard/Android/data/dev.manot40.ryzaai/files/assets")
        );
    }

    #[test]
    fn apk_asset_store_reads_stored_entries_under_prefix() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let dir = tempfile::tempdir().expect("tempdir");
        let apk_path = dir.path().join("test.apk");
        {
            let file = File::create(&apk_path).expect("create apk");
            let mut writer = zip::ZipWriter::new(file);
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            writer
                .start_file("assets/ryza/data/game-content.json", stored)
                .expect("start asset");
            writer.write_all(br#"{"ok":true}"#).expect("write asset");
            writer
                .start_file("AndroidManifest.xml", stored)
                .expect("start manifest");
            writer.write_all(b"manifest").expect("write manifest");
            writer.finish().expect("finish zip");
        }

        let store = ApkAssetStore::open(&apk_path, ApkAssetStore::APK_ASSET_PREFIX).expect("open");
        assert_eq!(store.len(), 1);
        assert!(store.exists("data/game-content.json"));
        assert!(!store.exists("AndroidManifest.xml"));
        assert_eq!(
            store.read("data/game-content.json").expect("read"),
            br#"{"ok":true}"#
        );
        assert!(matches!(
            store.read("../AndroidManifest.xml"),
            Err(AssetError::InvalidPath(_))
        ));
    }

    #[test]
    fn find_apk_path_in_maps_prefers_base_apk() {
        let maps = "\
70000000-70010000 r--p 00000000 fd:01 123 /system/framework/framework-res.apk
71000000-71020000 r--p 00000000 fd:01 456 /data/app/~~abc==/dev.manot40.ryzaai-xyz==/base.apk
72000000-72030000 r-xp 00000000 fd:01 789 /data/app/~~abc==/dev.manot40.ryzaai-xyz==/lib/arm64/libnsh.so
";
        assert_eq!(
            find_apk_path_in_maps(maps),
            Some(PathBuf::from(
                "/data/app/~~abc==/dev.manot40.ryzaai-xyz==/base.apk"
            ))
        );
    }
}
