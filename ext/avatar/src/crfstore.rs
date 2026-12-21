//! User-imported custom costume (`.crf`) ZIP validator and on-disk outfit store.
//!
//! Ports functional parity of `legacy/src/lib/avatar/crfstore.ts`: archives are capped at
//! 64 MiB and 64 entries, entry names are flattened with a strict traversal guard, and the
//! archive must contain one single-page `.atlas` whose `size:` matches the PNG IHDR, a
//! Spine `4.2.*` `.skel` header, and a `_gesture.json` with `emotionalGesture`.
//!
//! Imported outfits are unpacked atomically under `<outfits_dir>/<id>/` (runtime root:
//! `data_dir()/outfits/<id>/`) with a per-outfit manifest and a top-level `index.json`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum accepted `.crf` archive size (64 MiB).
pub const MAX_CRF_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum entries allowed in a `.crf` archive.
pub const MAX_CRF_ENTRIES: usize = 64;

const INDEX_FILE: &str = "index.json";
const MANIFEST_FILE: &str = ".ryza-manifest.json";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Errors from `.crf` validation, persistence, or CRUD operations.
#[derive(Debug, Error)]
pub enum CrfError {
    /// The archive exceeds the 64 MiB size limit.
    #[error("CRF archive exceeds {max} bytes (got {actual})")]
    ArchiveTooLarge {
        /// Actual archive length in bytes.
        actual: u64,
        /// Maximum allowed length in bytes.
        max: u64,
    },
    /// The archive has more entries than allowed.
    #[error("too many ZIP entries: {count} (limit {max})")]
    TooManyEntries {
        /// Actual entry count.
        count: usize,
        /// Maximum allowed entry count.
        max: usize,
    },
    /// The bytes are not a readable ZIP archive.
    #[error("not a valid ZIP archive: {0}")]
    InvalidZip(String),
    /// A ZIP entry name failed the traversal/absolute-path guard.
    #[error("invalid ZIP entry name {name:?}: {reason}")]
    InvalidEntryName {
        /// Raw entry name.
        name: String,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// Two entries flatten to the same filename.
    #[error("ZIP contains duplicate file: {0}")]
    DuplicateFile(String),
    /// No `.atlas`/`.png`/`.skel`/`.json` files were present.
    #[error("ZIP contains no valid assets")]
    NoAssets,
    /// Extracted content exceeds the 64 MiB budget.
    #[error("extracted content exceeds {max} bytes")]
    ExtractedTooLarge {
        /// Maximum extraction budget in bytes.
        max: u64,
    },
    /// The archive must contain exactly one `.atlas`.
    #[error("must contain exactly 1 .atlas file (single-page atlas), found {0}")]
    AtlasCount(usize),
    /// Required companion file is missing.
    #[error("missing required CRF file: {0}")]
    MissingFile(String),
    /// The atlas declares more or fewer than one PNG page line.
    #[error("only single-page atlases are supported")]
    MultiPageAtlas,
    /// The atlas page line does not match `<base>.png`.
    #[error("atlas texture name does not match png filename")]
    AtlasPageNameMismatch,
    /// The atlas has no `size: W,H` declaration.
    #[error("atlas is missing size declaration")]
    MissingAtlasSize,
    /// PNG header/IHDR is missing or malformed.
    #[error("texture is not a valid PNG")]
    InvalidPng,
    /// PNG dimensions exceed the atlas edge limit.
    #[error("PNG size {width}x{height} exceeds the {max}px atlas limit")]
    TextureTooLarge {
        /// PNG IHDR width.
        width: u32,
        /// PNG IHDR height.
        height: u32,
        /// Maximum accepted edge length.
        max: u32,
    },
    /// PNG dimensions disagree with the atlas size declaration.
    #[error(
        "PNG size {png_width}x{png_height} does not match atlas declaration {atlas_width}x{atlas_height}"
    )]
    SizeMismatch {
        /// PNG IHDR width.
        png_width: u32,
        /// PNG IHDR height.
        png_height: u32,
        /// Atlas declared width.
        atlas_width: u32,
        /// Atlas declared height.
        atlas_height: u32,
    },
    /// Skeleton binary header is not Spine 4.2.
    #[error("only Spine 4.2 skeletons are supported")]
    UnsupportedSkeletonVersion,
    /// `_gesture.json` is not valid JSON.
    #[error("gesture file is not valid JSON: {0}")]
    InvalidGestureJson(String),
    /// `_gesture.json` lacks an `emotionalGesture` table.
    #[error("gesture file is missing emotionalGesture table")]
    MissingEmotionalGesture,
    /// An outfit id contains unsafe path characters.
    #[error("invalid CRF outfit id: {0:?}")]
    InvalidId(String),
    /// Filesystem I/O failed.
    #[error("CRF storage I/O error at {path}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// Stored metadata JSON is corrupt or inconsistent.
    #[error("CRF metadata is corrupt: {0}")]
    CorruptMetadata(String),
}

/// Metadata persisted for an imported outfit (legacy `CrfMetaEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrfManifestEntry {
    /// Sanitized outfit id / directory name.
    pub id: String,
    /// Atlas base filename without extension.
    pub base: String,
    /// Always `true` for user-imported outfits (parity with legacy metadata).
    pub imported: bool,
    /// Import time in milliseconds since the Unix epoch.
    pub added_at: u64,
}

/// Validated `.crf` contents (legacy `ValidationResult`).
#[derive(Debug, Clone)]
pub struct CrfValidation {
    /// Sanitized outfit id.
    pub id: String,
    /// Atlas base filename without extension.
    pub base: String,
    /// Selected files keyed by flattened filename.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Parsed `_gesture.json` document.
    pub gesture: serde_json::Value,
}

/// Stored outfit read back from disk (legacy `CrfRecord`).
#[derive(Debug, Clone)]
pub struct CrfRecord {
    /// Sanitized outfit id.
    pub id: String,
    /// Atlas base filename without extension.
    pub base: String,
    /// Stored files keyed by filename.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Parsed gesture document.
    pub gesture: serde_json::Value,
    /// Import time in milliseconds since the Unix epoch.
    pub added_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OutfitManifest {
    id: String,
    base: String,
    imported: bool,
    added_at: u64,
    files: Vec<String>,
}

#[derive(Debug, Clone)]
struct SelectedEntry {
    name: String,
    index: usize,
}

/// Normalizes a ZIP entry name to a flat filename with a strict traversal guard.
///
/// Rejects empty names, NUL bytes, backslash separators, absolute paths, colon/drive
/// prefixes, and `..` components. Nested paths keep their final filename, matching legacy
/// `safeName('foo/bar/baz.png') == 'baz.png'` while being stricter about Windows paths.
///
/// # Errors
///
/// Returns [`CrfError::InvalidEntryName`] when `path` is unsafe.
pub fn safe_name(path: &str) -> Result<String, CrfError> {
    validate_zip_path(path).map_err(|reason| CrfError::InvalidEntryName {
        name: path.to_owned(),
        reason,
    })?;
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.is_empty() || name == "." {
        return Err(CrfError::InvalidEntryName {
            name: path.to_owned(),
            reason: "empty or dot filename",
        });
    }
    Ok(name.to_owned())
}

/// Returns true when the Spine `.skel` binary header declares version `4.2.*`.
///
/// Layout: 8-byte hash, one-byte varint string length (`4..=32`), then the version string.
#[must_use]
pub fn skeleton_version_ok(bytes: &[u8]) -> bool {
    if bytes.len() < 14 {
        return false;
    }
    let len = usize::from(bytes[8]);
    if !(4..=32).contains(&len) || bytes.len() < 9 + len {
        return false;
    }
    bytes
        .get(9..9 + len)
        .is_some_and(|version| version.starts_with(b"4.2."))
}

/// Reads PNG width and height from the IHDR chunk.
#[must_use]
pub fn png_size(png_bytes: &[u8]) -> Option<(u32, u32)> {
    crate::renderer::texture::png_dimensions(png_bytes)
}

/// Validates a file map extracted from a `.crf` archive (legacy `validateCrf`).
///
/// # Errors
///
/// Returns [`CrfError`] when the atlas/page/file set, PNG dimensions, Spine header, or
/// gesture table does not match the `.crf` contract.
pub fn validate_crf(files: BTreeMap<String, Vec<u8>>) -> Result<CrfValidation, CrfError> {
    let atlases: Vec<&String> = files
        .keys()
        .filter(|name| has_extension(name, "atlas"))
        .collect();
    if atlases.len() != 1 {
        return Err(CrfError::AtlasCount(atlases.len()));
    }
    let atlas_name = atlases[0].clone();
    let base = strip_extension(&atlas_name, "atlas")
        .unwrap_or(&atlas_name)
        .to_owned();
    let png_name = format!("{base}.png");
    let skel_name = format!("{base}.skel");
    let gesture_name = format!("{base}_gesture.json");
    for required in [&png_name, &skel_name, &gesture_name] {
        if !files.contains_key(required) {
            return Err(CrfError::MissingFile(required.clone()));
        }
    }

    let atlas_bytes = files
        .get(&atlas_name)
        .map(Vec::as_slice)
        .ok_or_else(|| CrfError::MissingFile(atlas_name.clone()))?;
    let atlas_text = String::from_utf8_lossy(atlas_bytes);
    let page_lines: Vec<&str> = atlas_text
        .lines()
        .map(str::trim)
        .filter(|line| has_extension(line, "png"))
        .collect();
    if page_lines.len() != 1 {
        return Err(CrfError::MultiPageAtlas);
    }
    if page_lines[0] != png_name.as_str() {
        return Err(CrfError::AtlasPageNameMismatch);
    }

    let (atlas_width, atlas_height) =
        parse_atlas_size(&atlas_text).ok_or(CrfError::MissingAtlasSize)?;
    let png_bytes = files
        .get(&png_name)
        .map(Vec::as_slice)
        .ok_or_else(|| CrfError::MissingFile(png_name.clone()))?;
    let (png_width, png_height) = png_size(png_bytes).ok_or(CrfError::InvalidPng)?;
    // Reject decompression bombs at import: the archive cap bounds compressed bytes, not
    // the decoded `w * h * 4` buffer the first skin load would allocate.
    if crate::renderer::texture::check_atlas_dims(png_width, png_height).is_err() {
        return Err(CrfError::TextureTooLarge {
            width: png_width,
            height: png_height,
            max: crate::renderer::texture::MAX_ATLAS_DIM,
        });
    }
    if png_width != atlas_width || png_height != atlas_height {
        return Err(CrfError::SizeMismatch {
            png_width,
            png_height,
            atlas_width,
            atlas_height,
        });
    }

    let skel_bytes = files
        .get(&skel_name)
        .map(Vec::as_slice)
        .ok_or_else(|| CrfError::MissingFile(skel_name.clone()))?;
    if !skeleton_version_ok(skel_bytes) {
        return Err(CrfError::UnsupportedSkeletonVersion);
    }

    let gesture_bytes = files
        .get(&gesture_name)
        .map(Vec::as_slice)
        .ok_or_else(|| CrfError::MissingFile(gesture_name.clone()))?;
    let gesture: serde_json::Value = serde_json::from_slice(gesture_bytes)
        .map_err(|err| CrfError::InvalidGestureJson(err.to_string()))?;
    let has_emotional = gesture
        .as_object()
        .and_then(|object| object.get("emotionalGesture"))
        .is_some_and(is_js_truthy);
    if !has_emotional {
        return Err(CrfError::MissingEmotionalGesture);
    }

    let id = crf_id_from_base(&base);
    Ok(CrfValidation {
        id,
        base,
        files,
        gesture,
    })
}

/// Parses, validates, and extracts a `.zip`/`.crf` archive held in memory.
///
/// Archive size, entry count, path safety, duplicate flattened names, decompression
/// budget, and full `.crf` validation are enforced before any filesystem write occurs.
///
/// # Errors
///
/// Returns [`CrfError`] for invalid ZIP data, unsafe entries, size/count limits, missing
/// assets, or failed `.crf` validation.
pub fn parse_crf_archive(archive: &[u8]) -> Result<CrfValidation, CrfError> {
    let archive_len = u64::try_from(archive.len()).unwrap_or(u64::MAX);
    check_archive_len(archive_len)?;

    let mut archive = zip::ZipArchive::new(Cursor::new(archive))
        .map_err(|err| CrfError::InvalidZip(err.to_string()))?;
    let entry_count = archive.len();
    if entry_count > MAX_CRF_ENTRIES {
        return Err(CrfError::TooManyEntries {
            count: entry_count,
            max: MAX_CRF_ENTRIES,
        });
    }

    let mut selected = Vec::new();
    let mut declared_total = 0_u64;
    for index in 0..entry_count {
        let entry = archive
            .by_index_raw(index)
            .map_err(|err| CrfError::InvalidZip(err.to_string()))?;
        if entry.encrypted() {
            return Err(CrfError::InvalidZip(format!(
                "encrypted entry {:?} is not supported",
                entry.name()
            )));
        }
        let raw_name = entry.name().to_owned();
        validate_zip_path(&raw_name).map_err(|reason| CrfError::InvalidEntryName {
            name: raw_name.clone(),
            reason,
        })?;
        if raw_name.ends_with('/') {
            continue;
        }
        let name = safe_name(&raw_name)?;
        if !is_asset_name(&name) {
            continue;
        }
        if selected
            .iter()
            .any(|existing: &SelectedEntry| existing.name == name)
        {
            return Err(CrfError::DuplicateFile(name));
        }
        let declared_size = entry.size();
        declared_total = declared_total
            .checked_add(declared_size)
            .filter(|total| *total <= MAX_CRF_BYTES)
            .ok_or(CrfError::ExtractedTooLarge { max: MAX_CRF_BYTES })?;
        selected.push(SelectedEntry { name, index });
    }
    if selected.is_empty() {
        return Err(CrfError::NoAssets);
    }

    let mut files = BTreeMap::new();
    let mut extracted_total = 0_u64;
    for approved in selected {
        let mut entry = archive
            .by_index(approved.index)
            .map_err(|err| CrfError::InvalidZip(err.to_string()))?;
        let remaining = MAX_CRF_BYTES - extracted_total;
        let limit = remaining.saturating_add(1);
        let mut bytes = Vec::new();
        (&mut entry)
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|err| CrfError::InvalidZip(err.to_string()))?;
        let actual = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if actual > remaining {
            return Err(CrfError::ExtractedTooLarge { max: MAX_CRF_BYTES });
        }
        extracted_total = extracted_total.saturating_add(actual);
        files.insert(approved.name, bytes);
    }

    validate_crf(files)
}

/// On-disk store for user-imported `.crf` outfits under `<outfits_dir>/<id>/`.
#[derive(Debug, Clone)]
pub struct CrfStore {
    outfits_dir: PathBuf,
}

impl CrfStore {
    /// Opens a store rooted at `outfits_dir` (typically `data_dir()/outfits`).
    #[must_use]
    pub fn new(outfits_dir: impl Into<PathBuf>) -> Self {
        Self {
            outfits_dir: outfits_dir.into(),
        }
    }

    /// Opens a store at `data_dir/outfits`.
    #[must_use]
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::new(data_dir.as_ref().join("outfits"))
    }

    /// The outfits root directory.
    #[must_use]
    pub fn outfits_dir(&self) -> &Path {
        &self.outfits_dir
    }

    /// Validates, unpacks, and indexes a `.crf` archive, replacing an existing outfit id.
    ///
    /// Files are written into a staging directory, the manifest is written atomically, and
    /// the staging directory is swapped into `<outfits_dir>/<id>/` before `index.json` is
    /// updated atomically. On failure, the previous outfit directory and index are restored.
    ///
    /// # Errors
    ///
    /// Returns [`CrfError`] for validation failures, I/O errors, or corrupt stored metadata.
    pub fn import(&self, archive: &[u8]) -> Result<CrfValidation, CrfError> {
        let validation = parse_crf_archive(archive)?;
        let mut index = self.load_index()?;
        fs::create_dir_all(&self.outfits_dir).map_err(|source| CrfError::Io {
            path: self.outfits_dir.clone(),
            source,
        })?;

        let target_dir = self.outfits_dir.join(&validation.id);
        let staging_dir = unique_sibling(&target_dir, "staging");
        fs::create_dir(&staging_dir).map_err(|source| CrfError::Io {
            path: staging_dir.clone(),
            source,
        })?;

        let added_at = now_ms();
        let write_result = (|| -> Result<(), CrfError> {
            for (name, bytes) in &validation.files {
                let path = staging_dir.join(name);
                fs::write(&path, bytes).map_err(|source| CrfError::Io { path, source })?;
            }
            let manifest = OutfitManifest {
                id: validation.id.clone(),
                base: validation.base.clone(),
                imported: true,
                added_at,
                files: validation.files.keys().cloned().collect(),
            };
            let manifest_bytes = serde_json::to_vec_pretty(&manifest)
                .map_err(|err| CrfError::CorruptMetadata(err.to_string()))?;
            write_atomic(&staging_dir.join(MANIFEST_FILE), &manifest_bytes)
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }

        let backup_dir = unique_sibling(&target_dir, "backup");
        let had_target = target_dir.exists();
        if had_target && let Err(source) = fs::rename(&target_dir, &backup_dir) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(CrfError::Io {
                path: target_dir,
                source,
            });
        }
        if let Err(source) = fs::rename(&staging_dir, &target_dir) {
            if had_target {
                let _ = fs::rename(&backup_dir, &target_dir);
            }
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(CrfError::Io {
                path: target_dir,
                source,
            });
        }

        index.retain(|entry| entry.id != validation.id);
        index.push(CrfManifestEntry {
            id: validation.id.clone(),
            base: validation.base.clone(),
            imported: true,
            added_at,
        });
        if let Err(err) = self.save_index(&index) {
            let _ = fs::remove_dir_all(&target_dir);
            if had_target {
                let _ = fs::rename(&backup_dir, &target_dir);
            }
            return Err(err);
        }
        if had_target {
            let _ = fs::remove_dir_all(&backup_dir);
        }
        Ok(validation)
    }

    /// Lists imported outfit metadata in index order.
    ///
    /// # Errors
    ///
    /// Returns [`CrfError`] when `index.json` exists but is unreadable or corrupt.
    pub fn list(&self) -> Result<Vec<CrfManifestEntry>, CrfError> {
        self.load_index()
    }

    /// Reads a stored outfit and all of its packed files, or `None` if it is not present.
    ///
    /// # Errors
    ///
    /// Returns [`CrfError::InvalidId`] for unsafe ids, [`CrfError::Io`] for I/O failures,
    /// and [`CrfError::CorruptMetadata`] for invalid manifests or gesture JSON.
    pub fn get(&self, id: &str) -> Result<Option<CrfRecord>, CrfError> {
        let dir = self.outfit_dir(id)?;
        let manifest_path = dir.join(MANIFEST_FILE);
        let manifest_bytes = match fs::read(&manifest_path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(CrfError::Io {
                    path: manifest_path,
                    source,
                });
            }
        };
        let manifest: OutfitManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|err| CrfError::CorruptMetadata(err.to_string()))?;
        if manifest.id != id {
            return Err(CrfError::CorruptMetadata(format!(
                "manifest id {:?} does not match outfit directory {id:?}",
                manifest.id
            )));
        }
        let mut files = BTreeMap::new();
        for name in &manifest.files {
            let flat = safe_name(name).map_err(|_| {
                CrfError::CorruptMetadata(format!("unsafe stored filename {name:?}"))
            })?;
            if flat != *name {
                return Err(CrfError::CorruptMetadata(format!(
                    "stored filename must be flat: {name:?}"
                )));
            }
            let path = dir.join(name);
            let bytes = fs::read(&path).map_err(|source| CrfError::Io { path, source })?;
            files.insert(name.clone(), bytes);
        }
        let gesture_name = format!("{}_gesture.json", manifest.base);
        let gesture_bytes = files.get(&gesture_name).ok_or_else(|| {
            CrfError::CorruptMetadata(format!("missing gesture file {gesture_name:?}"))
        })?;
        let gesture = serde_json::from_slice(gesture_bytes)
            .map_err(|err| CrfError::CorruptMetadata(err.to_string()))?;
        Ok(Some(CrfRecord {
            id: manifest.id,
            base: manifest.base,
            files,
            gesture,
            added_at: manifest.added_at,
        }))
    }

    /// Deletes a stored outfit and updates the index; returns true if anything was removed.
    ///
    /// # Errors
    ///
    /// Returns [`CrfError::InvalidId`] for unsafe ids and [`CrfError`] on I/O or index errors.
    pub fn delete(&self, id: &str) -> Result<bool, CrfError> {
        let dir = self.outfit_dir(id)?;
        let mut index = self.load_index()?;
        let mut changed = false;
        let before = index.len();
        index.retain(|entry| entry.id != id);
        if index.len() != before {
            changed = true;
        }
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|source| CrfError::Io {
                path: dir.clone(),
                source,
            })?;
            changed = true;
        }
        if index.len() != before {
            self.save_index(&index)?;
        }
        Ok(changed)
    }

    fn outfit_dir(&self, id: &str) -> Result<PathBuf, CrfError> {
        validate_id(id)?;
        Ok(self.outfits_dir.join(id))
    }

    fn load_index(&self) -> Result<Vec<CrfManifestEntry>, CrfError> {
        let path = self.outfits_dir.join(INDEX_FILE);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|err| CrfError::CorruptMetadata(format!("{}: {err}", path.display()))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(source) => Err(CrfError::Io { path, source }),
        }
    }

    fn save_index(&self, entries: &[CrfManifestEntry]) -> Result<(), CrfError> {
        fs::create_dir_all(&self.outfits_dir).map_err(|source| CrfError::Io {
            path: self.outfits_dir.clone(),
            source,
        })?;
        let bytes = serde_json::to_vec_pretty(entries)
            .map_err(|err| CrfError::CorruptMetadata(err.to_string()))?;
        write_atomic(&self.outfits_dir.join(INDEX_FILE), &bytes)
    }
}

fn check_archive_len(len: u64) -> Result<(), CrfError> {
    if len > MAX_CRF_BYTES {
        return Err(CrfError::ArchiveTooLarge {
            actual: len,
            max: MAX_CRF_BYTES,
        });
    }
    Ok(())
}

fn validate_id(id: &str) -> Result<(), CrfError> {
    let valid = !id.is_empty()
        && id.len() <= 48
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if valid {
        Ok(())
    } else {
        Err(CrfError::InvalidId(id.to_owned()))
    }
}

fn validate_zip_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("empty entry name");
    }
    if path.contains('\0') {
        return Err("nul byte in entry name");
    }
    if path.contains('\\') {
        return Err("backslash path separator");
    }
    if path.starts_with('/') {
        return Err("absolute path");
    }
    if path.contains(':') {
        return Err("drive prefix or colon");
    }
    for part in path.split('/') {
        if part == ".." {
            return Err("parent path traversal");
        }
    }
    Ok(())
}

fn has_extension(name: &str, ext: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, actual)| actual.eq_ignore_ascii_case(ext))
}

fn strip_extension<'a>(name: &'a str, ext: &str) -> Option<&'a str> {
    let (stem, actual) = name.rsplit_once('.')?;
    actual.eq_ignore_ascii_case(ext).then_some(stem)
}

fn is_asset_name(name: &str) -> bool {
    !name.eq_ignore_ascii_case(MANIFEST_FILE)
        && ["atlas", "png", "skel", "json"]
            .iter()
            .any(|ext| has_extension(name, ext))
}

fn parse_atlas_size(text: &str) -> Option<(u32, u32)> {
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("size:") else {
            continue;
        };
        let rest = rest.trim_start();
        let width_digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if width_digits == 0 {
            continue;
        }
        let (width_text, rest) = rest.split_at(width_digits);
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix(',') else {
            continue;
        };
        let rest = rest.trim_start();
        let height_digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if height_digits == 0 {
            continue;
        }
        let height_text = &rest[..height_digits];
        if let (Ok(width), Ok(height)) = (width_text.parse(), height_text.parse()) {
            return Some((width, height));
        }
    }
    None
}

fn is_js_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
    }
}

fn crf_id_from_base(base: &str) -> String {
    let mut id: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    if id.is_empty() {
        id.push_str("imported");
    }
    id
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn unique_sibling(path: &Path, tag: &str) -> PathBuf {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("crf");
    path.with_file_name(format!(".{file_name}.{tag}.{}.{seq}", std::process::id()))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CrfError> {
    let parent = path.parent().ok_or_else(|| {
        CrfError::CorruptMetadata(format!("path has no parent: {}", path.display()))
    })?;
    fs::create_dir_all(parent).map_err(|source| CrfError::Io {
        path: parent.to_owned(),
        source,
    })?;
    let temp_path = unique_sibling(path, "tmp");
    fs::write(&temp_path, bytes).map_err(|source| CrfError::Io {
        path: temp_path.clone(),
        source,
    })?;
    if let Err(source) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(CrfError::Io {
            path: path.to_owned(),
            source,
        });
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write as _;

    use super::*;

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H',
            b'D', b'R',
        ];
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    fn skel_header(version: &str) -> Vec<u8> {
        let mut bytes = vec![0_u8; 8];
        bytes.push(u8::try_from(version.len() + 1).expect("version length"));
        bytes.extend_from_slice(version.as_bytes());
        bytes.extend_from_slice(&[0, 0]);
        bytes
    }

    pub(crate) fn valid_crf_files(base: &str) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        files.insert(
            format!("{base}.atlas"),
            format!(
                "{base}.png\nsize: 64, 32\nformat: RGBA8888\nfilter: Linear, Linear\nrepeat: none\n"
            )
            .into_bytes(),
        );
        files.insert(format!("{base}.png"), png_header(64, 32));
        files.insert(format!("{base}.skel"), skel_header("4.2.43"));
        files.insert(
            format!("{base}_gesture.json"),
            br#"{"emotionalGesture":{"smile":"agree"}}"#.to_vec(),
        );
        files
    }

    fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            for &(name, data, deflated) in entries {
                let method = if deflated {
                    zip::CompressionMethod::Deflated
                } else {
                    zip::CompressionMethod::Stored
                };
                let options = zip::write::SimpleFileOptions::default().compression_method(method);
                writer.start_file(name, options).expect("start_file");
                writer.write_all(data).expect("write entry");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    pub(crate) fn zip_from_files(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
        // Keep one extra non-asset entry to verify filtering before validation.
        let mut entry_refs: Vec<(&str, &[u8], bool)> = vec![("readme.txt", b"ignored", false)];
        for (index, (name, bytes)) in files.iter().enumerate() {
            entry_refs.push((name.as_str(), bytes.as_slice(), index % 2 == 0));
        }
        build_zip(&entry_refs)
    }

    #[test]
    fn safe_name_flattens_paths_and_rejects_traversal() {
        assert_eq!(safe_name("foo/bar/baz.png").expect("flatten"), "baz.png");
        assert_eq!(safe_name("normal.atlas").expect("normal"), "normal.atlas");
        assert!(matches!(
            safe_name("/absolute/path.png"),
            Err(CrfError::InvalidEntryName { .. })
        ));
        assert!(matches!(
            safe_name("C:/path.png"),
            Err(CrfError::InvalidEntryName { .. })
        ));
        assert!(matches!(
            safe_name("C:\\path.png"),
            Err(CrfError::InvalidEntryName { .. })
        ));
        assert!(matches!(
            safe_name("foo/../bar.png"),
            Err(CrfError::InvalidEntryName { .. })
        ));
        assert!(matches!(
            safe_name("foo\\..\\bar.png"),
            Err(CrfError::InvalidEntryName { .. })
        ));
        assert!(matches!(
            safe_name("foo/bar\\baz.png"),
            Err(CrfError::InvalidEntryName { .. })
        ));
        assert!(matches!(
            safe_name(""),
            Err(CrfError::InvalidEntryName { .. })
        ));
    }

    #[test]
    fn skeleton_version_ok_checks_4_2_prefix() {
        let valid = skel_header("4.2.");
        assert!(skeleton_version_ok(&valid));
        let real_style = skel_header("4.2.43");
        assert!(skeleton_version_ok(&real_style));
        let legacy_shape = [0, 0, 0, 0, 0, 0, 0, 0, 4, 0x34, 0x2e, 0x32, 0x2e, 0];
        assert!(skeleton_version_ok(&legacy_shape));
        let invalid = skel_header("3.8.0");
        assert!(!skeleton_version_ok(&invalid));
        assert!(!skeleton_version_ok(&[]));
        let too_long = [0, 0, 0, 0, 0, 0, 0, 0, 33, 0x34, 0x2e, 0x32, 0x2e, 0, 0];
        assert!(!skeleton_version_ok(&too_long));
    }

    #[test]
    fn png_size_reads_ihdr_width_and_height() {
        let header = png_header(1024, 2048);
        assert_eq!(png_size(&header), Some((1024, 2048)));
        assert_eq!(png_size(&header[..16]), None);
        let mut bad = header;
        bad[0] = 0;
        assert_eq!(png_size(&bad), None);
        let mut no_ihdr = png_header(1, 1);
        no_ihdr[12..16].copy_from_slice(b"IDAT");
        assert_eq!(png_size(&no_ihdr), None);
    }

    #[test]
    fn validate_crf_accepts_complete_skin_set() {
        let base = "crf_custom_01";
        let files = valid_crf_files(base);
        let result = validate_crf(files).expect("valid crf");
        assert_eq!(result.id, base);
        assert_eq!(result.base, base);
        assert_eq!(result.files.len(), 4);
        assert!(result.gesture.get("emotionalGesture").is_some());
    }

    #[test]
    fn validate_crf_sanitizes_unsafe_base_into_id() {
        let base = "crf custom/01";
        let files = valid_crf_files(base);
        let result = validate_crf(files).expect("valid crf");
        assert_eq!(result.id, "crf_custom_01");
        assert_eq!(result.base, base);
    }

    #[test]
    fn validate_crf_requires_exactly_one_atlas() {
        assert!(matches!(
            validate_crf(BTreeMap::new()),
            Err(CrfError::AtlasCount(0))
        ));
        let mut files = valid_crf_files("crf_custom_01");
        files.insert("other.atlas".to_owned(), b"other.png\n".to_vec());
        assert!(matches!(validate_crf(files), Err(CrfError::AtlasCount(2))));
    }

    #[test]
    fn validate_crf_rejects_missing_files_and_bad_page_declarations() {
        let base = "crf_custom_01";
        let mut missing_png = valid_crf_files(base);
        missing_png.remove(&format!("{base}.png"));
        assert!(matches!(
            validate_crf(missing_png),
            Err(CrfError::MissingFile(_))
        ));

        let mut two_pages = valid_crf_files(base);
        two_pages.insert(
            format!("{base}.atlas"),
            format!("{base}.png\nother.png\nsize: 64, 32\n").into_bytes(),
        );
        assert!(matches!(
            validate_crf(two_pages),
            Err(CrfError::MultiPageAtlas)
        ));

        let mut mismatched_page = valid_crf_files(base);
        mismatched_page.insert(
            format!("{base}.atlas"),
            b"other.png\nsize: 64, 32\n".to_vec(),
        );
        assert!(matches!(
            validate_crf(mismatched_page),
            Err(CrfError::AtlasPageNameMismatch)
        ));
    }

    #[test]
    fn validate_crf_rejects_bad_size_skel_and_gesture() {
        let base = "crf_custom_01";
        let mut missing_size = valid_crf_files(base);
        missing_size.insert(
            format!("{base}.atlas"),
            format!("{base}.png\n").into_bytes(),
        );
        assert!(matches!(
            validate_crf(missing_size),
            Err(CrfError::MissingAtlasSize)
        ));

        let mut bad_png = valid_crf_files(base);
        bad_png.insert(format!("{base}.png"), b"not png".to_vec());
        assert!(matches!(validate_crf(bad_png), Err(CrfError::InvalidPng)));

        let mut size_mismatch = valid_crf_files(base);
        size_mismatch.insert(format!("{base}.png"), png_header(64, 33));
        assert!(matches!(
            validate_crf(size_mismatch),
            Err(CrfError::SizeMismatch { .. })
        ));

        let mut oversized = valid_crf_files(base);
        oversized.insert(
            format!("{base}.atlas"),
            format!("{base}.png\nsize: 30000, 30000\n").into_bytes(),
        );
        oversized.insert(format!("{base}.png"), png_header(30_000, 30_000));
        assert!(matches!(
            validate_crf(oversized),
            Err(CrfError::TextureTooLarge {
                width: 30_000,
                height: 30_000,
                ..
            })
        ));

        let mut old_skel = valid_crf_files(base);
        old_skel.insert(format!("{base}.skel"), skel_header("3.8.0"));
        assert!(matches!(
            validate_crf(old_skel),
            Err(CrfError::UnsupportedSkeletonVersion)
        ));

        let mut bad_json = valid_crf_files(base);
        bad_json.insert(format!("{base}_gesture.json"), b"{ not json".to_vec());
        assert!(matches!(
            validate_crf(bad_json),
            Err(CrfError::InvalidGestureJson(_))
        ));

        let mut no_gesture_table = valid_crf_files(base);
        no_gesture_table.insert(
            format!("{base}_gesture.json"),
            br#"{"other":true}"#.to_vec(),
        );
        assert!(matches!(
            validate_crf(no_gesture_table),
            Err(CrfError::MissingEmotionalGesture)
        ));
    }

    #[test]
    fn parse_crf_archive_flattens_nested_entries_and_supports_deflate() {
        let base = "crf_custom_02";
        let files = valid_crf_files(base);
        let nested = build_zip(&[
            (
                "pack/atlas/crf_custom_02.atlas",
                files.get("crf_custom_02.atlas").expect("atlas"),
                true,
            ),
            (
                "pack/crf_custom_02.png",
                files.get("crf_custom_02.png").expect("png"),
                false,
            ),
            (
                "pack/crf_custom_02.skel",
                files.get("crf_custom_02.skel").expect("skel"),
                true,
            ),
            (
                "pack/crf_custom_02_gesture.json",
                files.get("crf_custom_02_gesture.json").expect("gesture"),
                true,
            ),
            ("pack/", b"", false),
        ]);
        let validation = parse_crf_archive(&nested).expect("parse archive");
        assert_eq!(validation.id, base);
        assert!(validation.files.contains_key("crf_custom_02.atlas"));
        assert!(validation.files.contains_key("crf_custom_02.png"));
        assert!(validation.files.contains_key("crf_custom_02.skel"));
        assert!(validation.files.contains_key("crf_custom_02_gesture.json"));
        assert!(!validation.files.contains_key("pack/"));
    }

    #[test]
    fn parse_crf_archive_rejects_bad_zip_entries_and_limits() {
        assert!(matches!(
            parse_crf_archive(b"not a zip"),
            Err(CrfError::InvalidZip(_))
        ));

        let files = valid_crf_files("crf_custom_03");
        let duplicate = build_zip(&[
            (
                "a/crf_custom_03.png",
                files.get("crf_custom_03.png").expect("png"),
                false,
            ),
            (
                "b/crf_custom_03.png",
                files.get("crf_custom_03.png").expect("png"),
                false,
            ),
        ]);
        assert!(matches!(
            parse_crf_archive(&duplicate),
            Err(CrfError::DuplicateFile(name)) if name == "crf_custom_03.png"
        ));

        let empty_assets = build_zip(&[("readme.txt", b"hello", false)]);
        assert!(matches!(
            parse_crf_archive(&empty_assets),
            Err(CrfError::NoAssets)
        ));

        let traversal = build_zip(&[("../evil.atlas", b"x", false)]);
        assert!(matches!(
            parse_crf_archive(&traversal),
            Err(CrfError::InvalidEntryName { .. })
        ));
        let backslash = build_zip(&[("dir\\evil.png", b"x", false)]);
        assert!(matches!(
            parse_crf_archive(&backslash),
            Err(CrfError::InvalidEntryName { .. })
        ));

        let mut many_entries = Vec::new();
        for index in 0..=MAX_CRF_ENTRIES {
            many_entries.push((format!("file_{index}.txt"), Vec::new()));
        }
        let refs: Vec<(&str, &[u8], bool)> = many_entries
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice(), false))
            .collect();
        let too_many = build_zip(&refs);
        assert!(matches!(
            parse_crf_archive(&too_many),
            Err(CrfError::TooManyEntries {
                count,
                max: MAX_CRF_ENTRIES
            }) if count == MAX_CRF_ENTRIES + 1
        ));
    }

    #[test]
    fn archive_length_guard_enforces_64_mib() {
        assert!(check_archive_len(MAX_CRF_BYTES).is_ok());
        assert!(matches!(
            check_archive_len(MAX_CRF_BYTES + 1),
            Err(CrfError::ArchiveTooLarge { .. })
        ));
    }

    #[test]
    fn crf_store_import_list_get_delete_round_trip() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = CrfStore::in_data_dir(temp.path());
        assert_eq!(store.outfits_dir(), temp.path().join("outfits"));

        let base = "crf_custom_04";
        let files = valid_crf_files(base);
        let archive = zip_from_files(&files);
        let validation = store.import(&archive).expect("import");
        assert_eq!(validation.id, base);

        let outfit_dir = temp.path().join("outfits").join(base);
        assert!(outfit_dir.join(format!("{base}.atlas")).is_file());
        assert!(outfit_dir.join(format!("{base}.png")).is_file());
        assert!(outfit_dir.join(format!("{base}.skel")).is_file());
        assert!(outfit_dir.join(format!("{base}_gesture.json")).is_file());
        assert!(outfit_dir.join(MANIFEST_FILE).is_file());

        let listed = store.list().expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, base);
        assert_eq!(listed[0].base, base);
        assert!(listed[0].imported);
        assert!(listed[0].added_at > 0);

        let record = store.get(base).expect("get").expect("present");
        assert_eq!(record.id, base);
        assert_eq!(record.base, base);
        assert_eq!(record.files.len(), 4);
        assert_eq!(
            record.files.get(&format!("{base}.atlas")),
            files.get(&format!("{base}.atlas"))
        );
        assert!(record.gesture.get("emotionalGesture").is_some());
        assert!(store.get("missing").expect("missing").is_none());

        assert!(store.delete(base).expect("delete"));
        assert!(!store.delete(base).expect("delete again"));
        assert!(store.get(base).expect("get after delete").is_none());
        assert_eq!(store.list().expect("list after delete"), Vec::new());
        assert!(!outfit_dir.exists());
    }

    #[test]
    fn crf_store_import_overwrites_existing_id_and_preserves_extra_pngs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = CrfStore::new(temp.path().join("outfits"));
        let base = "crf_custom_05";
        let mut files = valid_crf_files(base);
        files.insert(format!("{base}nsfw.png"), png_header(64, 32));
        let first = zip_from_files(&files);
        store.import(&first).expect("first import");

        let mut second_files = valid_crf_files(base);
        second_files.insert(format!("{base}nsfw.png"), png_header(64, 32));
        second_files.insert(
            format!("{base}_gesture.json"),
            br#"{"emotionalGesture":{"smile":"question"}}"#.to_vec(),
        );
        let second = zip_from_files(&second_files);
        store.import(&second).expect("second import");

        let listed = store.list().expect("list");
        assert_eq!(listed.len(), 1, "overwrite keeps a single index entry");
        let record = store.get(base).expect("get").expect("present");
        assert!(record.files.contains_key(&format!("{base}nsfw.png")));
        assert_eq!(
            record
                .gesture
                .get("emotionalGesture")
                .and_then(|value| value.get("smile"))
                .and_then(serde_json::Value::as_str),
            Some("question")
        );
    }

    #[test]
    fn crf_store_rejects_invalid_archive_without_writing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = CrfStore::new(temp.path().join("outfits"));
        let err = store.import(b"not a zip").expect_err("invalid archive");
        assert!(matches!(err, CrfError::InvalidZip(_)));
        assert_eq!(store.list().expect("list"), Vec::new());
        assert!(!temp.path().join("outfits").join("crf_custom_06").exists());
    }

    #[test]
    fn crf_store_rejects_unsafe_outfit_ids() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = CrfStore::new(temp.path().join("outfits"));
        assert!(matches!(store.get("../evil"), Err(CrfError::InvalidId(_))));
        assert!(matches!(
            store.delete("bad/id"),
            Err(CrfError::InvalidId(_))
        ));
    }
}
