//! Recorded voicebank reader and `.env.json` loudness-envelope loader.
//!
//! Ports `legacy/src/lib/audio/voicebank.ts`: resolves the six recorded
//! voice locales (`ja`, `en`, `zh-tw`, `id`, `hi`, `pt-br`), loads the
//! `_index/voice_bank.json` catalog, picks alarm/well-done clips with the
//! legacy fallback chain, and parses companion `.env.json` envelopes for
//! crisp recorded lip-sync.
//!
//! Catalog paths are written `assets/audio/...` while [`AssetStore`] is
//! rooted at `.assets/`; [`asset_rel_path`] strips the leading layer so
//! callers can pass catalog paths through unchanged.

use std::collections::BTreeMap;

use serde::Deserialize;
use shared::{AssetError, AssetStore, Envelope};
use thiserror::Error;

/// Path of the voicebank catalog inside `AssetStore`.
pub const VOICE_BANK_INDEX_PATH: &str = "_index/voice_bank.json";

/// The six recorded voice locales shipped with the assets.
pub const RECORDED_VOICE_LOCALES: [&str; 6] = ["ja", "en", "zh-tw", "id", "hi", "pt-br"];

/// Locale subdirectories used per clip category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceLocaleConfig {
    /// Alarm/well-done clip directory.
    pub alarm: &'static str,
    /// Tap-voice clip directory.
    pub tap: &'static str,
    /// Prologue clip directory.
    pub prologue: &'static str,
}

/// Maps a configured voice language to the bundled clip directories
/// (legacy `getVoiceLocale`).
#[must_use]
pub fn voice_locale(lang: &str) -> VoiceLocaleConfig {
    let normalized = lang.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "zh" | "zh-tw" => VoiceLocaleConfig {
            alarm: "zh-tw",
            tap: "zh-tw",
            prologue: "zh-tw",
        },
        "en" => VoiceLocaleConfig {
            alarm: "en",
            tap: "en",
            prologue: "en",
        },
        "hi" => VoiceLocaleConfig {
            alarm: "hi",
            tap: "hi-in",
            prologue: "hi-in",
        },
        "id" => VoiceLocaleConfig {
            alarm: "id",
            tap: "id-id",
            prologue: "id-id",
        },
        "pt-br" => VoiceLocaleConfig {
            alarm: "pt-br",
            tap: "pt-br",
            prologue: "pt-br",
        },
        // `ja` and unknown languages fall back to the Japanese clips.
        _ => VoiceLocaleConfig {
            alarm: "ja",
            tap: "jp",
            prologue: "jp",
        },
    }
}

/// Nested voicebank catalog:
/// `locale -> style -> kind -> time-of-day -> clip paths`.
pub type VoiceBankIndex =
    BTreeMap<String, BTreeMap<String, BTreeMap<String, BTreeMap<String, Vec<String>>>>>;

/// Voicebank loading/parsing failures.
#[derive(Debug, Error)]
pub enum VoiceBankError {
    /// Asset store lookup failed.
    #[error("voicebank asset error: {0}")]
    Asset(#[from] AssetError),
    /// Voicebank or envelope JSON was invalid.
    #[error("voicebank json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Result alias for voicebank operations.
pub type VoiceBankResult<T> = Result<T, VoiceBankError>;

/// Converts a catalog path (`assets/audio/...` or `/assets/...`) into a
/// path relative to [`AssetStore`]'s `.assets/` root.
#[must_use]
pub fn asset_rel_path(path: &str) -> &str {
    let trimmed = path.trim_start_matches('/');
    trimmed.strip_prefix("assets/").unwrap_or(trimmed)
}

/// Derives the companion envelope path for an audio clip.
///
/// Returns `None` when `clip` does not end in a supported audio extension
/// (`.m4a`, `.wav`, `.mp3`, `.ogg`).
#[must_use]
pub fn env_path_for(clip: &str) -> Option<String> {
    let (stem, extension) = clip.rsplit_once('.')?;
    let is_audio = matches!(
        extension.to_ascii_lowercase().as_str(),
        "m4a" | "wav" | "mp3" | "ogg"
    );
    is_audio.then(|| format!("{stem}.env.json"))
}

/// Optional variant of [`env_path_for`].
#[must_use]
pub fn env_path(clip: Option<&str>) -> Option<String> {
    clip.and_then(env_path_for)
}

#[derive(Debug, Deserialize)]
struct RawEnvelope {
    #[serde(
        rename = "windowMs",
        alias = "frameMs",
        alias = "frame_ms",
        default = "default_window_ms"
    )]
    window_ms: f64,
    #[serde(default)]
    envelope: Vec<f32>,
}

fn default_window_ms() -> f64 {
    20.0
}

/// Parses a `.env.json` document into a shared timestamped [`Envelope`].
///
/// # Errors
///
/// Returns [`VoiceBankError::Json`] when the document is not valid JSON or
/// does not match the envelope shape.
pub fn parse_envelope_json(text: &str) -> VoiceBankResult<Envelope> {
    let raw: RawEnvelope = serde_json::from_str(text)?;
    let rounded = raw.window_ms.round();
    let frame_ms = if rounded.is_finite() && rounded >= 1.0 {
        rounded.min(f64::from(u32::MAX)) as u32
    } else {
        20
    };
    Ok(Envelope::new(frame_ms, raw.envelope))
}

/// Loads the companion `.env.json` envelope for `clip`, if present.
///
/// Returns `Ok(None)` when `clip` has no companion envelope file.
///
/// # Errors
///
/// Returns [`VoiceBankError::Asset`] on non-`NotFound` store failures and
/// [`VoiceBankError::Json`] when an existing envelope is malformed.
pub fn load_envelope(store: &dyn AssetStore, clip: &str) -> VoiceBankResult<Option<Envelope>> {
    let Some(path) = env_path_for(clip) else {
        return Ok(None);
    };
    match store.read(asset_rel_path(&path)) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            Ok(Some(parse_envelope_json(&text)?))
        }
        Err(AssetError::NotFound(_)) => Ok(None),
        Err(error) => Err(VoiceBankError::Asset(error)),
    }
}

/// Recorded clip bytes plus an optional lip-sync envelope loaded from the
/// asset store.
#[derive(Debug, Clone)]
pub struct LoadedVoiceClip {
    /// Raw encoded audio bytes (`.m4a`, `.wav`, `.mp3`, or `.ogg`).
    pub audio: Vec<u8>,
    /// Parsed companion envelope, when one exists and was readable.
    pub envelope: Option<Envelope>,
}

/// Loads a recorded clip and its companion envelope from `store`.
///
/// A malformed companion envelope is ignored (logged) so audio playback
/// still succeeds and falls back to live Voice-bus RMS.
///
/// # Errors
///
/// Returns [`VoiceBankError::Asset`] when the clip audio itself cannot be
/// read.
pub fn load_clip(store: &dyn AssetStore, clip_path: &str) -> VoiceBankResult<LoadedVoiceClip> {
    let audio = store.read(asset_rel_path(clip_path))?;
    let envelope = match load_envelope(store, clip_path) {
        Ok(envelope) => envelope,
        Err(error) => {
            tracing::warn!(%error, clip = clip_path, "ignoring unreadable voicebank envelope");
            None
        }
    };
    Ok(LoadedVoiceClip { audio, envelope })
}

/// Runtime voicebank lookup over a parsed [`VoiceBankIndex`].
#[derive(Debug, Clone, Default)]
pub struct VoiceBank {
    index: VoiceBankIndex,
}

impl VoiceBank {
    /// Empty bank (picking always yields `None` until loaded).
    #[must_use]
    pub fn new() -> Self {
        Self {
            index: VoiceBankIndex::new(),
        }
    }

    /// Wraps an already-parsed index.
    #[must_use]
    pub fn from_index(index: VoiceBankIndex) -> Self {
        Self { index }
    }

    /// Parses `_index/voice_bank.json` text.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceBankError::Json`] for malformed catalog JSON.
    pub fn from_json(json: &str) -> VoiceBankResult<Self> {
        let index: VoiceBankIndex = serde_json::from_str(json)?;
        Ok(Self { index })
    }

    /// Loads `_index/voice_bank.json` from `store`.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceBankError::Asset`] when the catalog is missing and
    /// [`VoiceBankError::Json`] when it is malformed.
    pub fn load(store: &dyn AssetStore) -> VoiceBankResult<Self> {
        let bytes = store.read(VOICE_BANK_INDEX_PATH)?;
        let text = String::from_utf8_lossy(&bytes);
        Self::from_json(&text)
    }

    /// The underlying catalog.
    #[must_use]
    pub fn index(&self) -> &VoiceBankIndex {
        &self.index
    }

    /// True when no catalog entries are loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// All candidate clips for `(kind, style, tod, lang)` using the legacy
    /// fallback chain: locale -> `ja` -> `en`, style -> `normal`, kind ->
    /// `goodMorning`, tod -> `daytime` -> first key.
    #[must_use]
    pub fn candidates(&self, kind: &str, style: &str, tod: &str, lang: &str) -> Option<&[String]> {
        let locale = voice_locale(lang).alarm;
        let locale_map = self
            .index
            .get(locale)
            .or_else(|| self.index.get("ja"))
            .or_else(|| self.index.get("en"))?;
        let style_map = locale_map.get(style).or_else(|| locale_map.get("normal"))?;
        let kind_map = style_map
            .get(kind)
            .or_else(|| style_map.get("goodMorning"))?;
        let clips = kind_map
            .get(tod)
            .or_else(|| kind_map.get("daytime"))
            .or_else(|| kind_map.values().next())?;
        (!clips.is_empty()).then_some(clips.as_slice())
    }

    /// Picks the first deterministic candidate clip path for
    /// `(kind, style, tod, lang)`.
    ///
    /// Callers that want variety can index into [`VoiceBank::candidates`].
    #[must_use]
    pub fn pick(&self, kind: &str, style: &str, tod: &str, lang: &str) -> Option<&str> {
        self.candidates(kind, style, tod, lang)?
            .first()
            .map(String::as_str)
    }
}

/// Builds the catalog path for prologue clip `n` in the locale for `lang`.
#[must_use]
pub fn prologue_path(lang: &str, n: u32) -> String {
    format!(
        "assets/audio/prologue/{}/prologue_{n:02}.m4a",
        voice_locale(lang).prologue
    )
}

/// Picks a tap-voice clip from a flat `_index/tap_voice.json` catalog,
/// mirroring `SoundManager.tapVoice` (exact locale/style/key match, then
/// Japanese fallback).
#[must_use]
pub fn select_tap_clip<'a>(
    files: &'a [String],
    overlay_id: &str,
    mode: &str,
    lang: &str,
) -> Option<&'a str> {
    let locale = voice_locale(lang).tap;
    let style = if mode == "asmr" { "asmr" } else { "normal" };
    let key = overlay_id
        .trim_end_matches("_active")
        .trim_end_matches("_idle");
    if key.is_empty() {
        return None;
    }
    let locale_marker = format!("/{locale}/");
    let style_marker = format!("_{style}_");
    let exact = files.iter().find(|path| {
        path.contains(&locale_marker) && path.contains(key) && path.contains(&style_marker)
    });
    if exact.is_some() {
        return exact.map(String::as_str);
    }
    files
        .iter()
        .find(|path| path.contains("/jp/") && path.contains(key))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use shared::{AssetError, AssetResult};

    struct MemStore {
        files: BTreeMap<String, Vec<u8>>,
    }

    impl MemStore {
        fn new() -> Self {
            Self {
                files: BTreeMap::new(),
            }
        }

        fn insert(&mut self, path: &str, bytes: impl Into<Vec<u8>>) {
            self.files.insert(path.to_owned(), bytes.into());
        }
    }

    impl AssetStore for MemStore {
        fn read(&self, rel: &str) -> AssetResult<Vec<u8>> {
            self.files
                .get(rel)
                .cloned()
                .ok_or_else(|| AssetError::NotFound(rel.to_owned()))
        }

        fn resolve(&self, rel: &str) -> AssetResult<PathBuf> {
            if self.files.contains_key(rel) {
                Ok(PathBuf::from(rel))
            } else {
                Err(AssetError::NotFound(rel.to_owned()))
            }
        }
    }

    fn mock_index() -> VoiceBankIndex {
        let mut index = VoiceBankIndex::new();
        for locale in RECORDED_VOICE_LOCALES {
            let mut normal = BTreeMap::new();
            let mut good_morning = BTreeMap::new();
            good_morning.insert(
                "morning".to_owned(),
                vec![format!(
                    "assets/audio/alarm/{locale}/normal/goodMorning/morning/1.m4a"
                )],
            );
            normal.insert("goodMorning".to_owned(), good_morning);
            let mut task = BTreeMap::new();
            task.insert(
                "daytime".to_owned(),
                vec![format!(
                    "assets/audio/alarm/{locale}/normal/task/daytime/1.m4a"
                )],
            );
            normal.insert("task".to_owned(), task);
            let mut styles = BTreeMap::new();
            styles.insert("normal".to_owned(), normal);
            index.insert(locale.to_owned(), styles);
        }
        index
    }

    #[test]
    fn voice_locale_maps_legacy_directories() {
        assert_eq!(
            voice_locale("ja"),
            VoiceLocaleConfig {
                alarm: "ja",
                tap: "jp",
                prologue: "jp"
            }
        );
        assert_eq!(
            voice_locale("zh"),
            VoiceLocaleConfig {
                alarm: "zh-tw",
                tap: "zh-tw",
                prologue: "zh-tw"
            }
        );
        assert_eq!(
            voice_locale("zh-tw"),
            VoiceLocaleConfig {
                alarm: "zh-tw",
                tap: "zh-tw",
                prologue: "zh-tw"
            }
        );
        assert_eq!(
            voice_locale("en"),
            VoiceLocaleConfig {
                alarm: "en",
                tap: "en",
                prologue: "en"
            }
        );
        assert_eq!(
            voice_locale("hi"),
            VoiceLocaleConfig {
                alarm: "hi",
                tap: "hi-in",
                prologue: "hi-in"
            }
        );
        assert_eq!(
            voice_locale("id"),
            VoiceLocaleConfig {
                alarm: "id",
                tap: "id-id",
                prologue: "id-id"
            }
        );
        assert_eq!(
            voice_locale("pt-br"),
            VoiceLocaleConfig {
                alarm: "pt-br",
                tap: "pt-br",
                prologue: "pt-br"
            }
        );
        assert_eq!(voice_locale("unknown"), voice_locale("ja"));
        assert_eq!(voice_locale(" EN "), voice_locale("en"));
    }

    #[test]
    fn all_six_recorded_locales_resolve_alarm_clips() {
        assert_eq!(
            RECORDED_VOICE_LOCALES,
            ["ja", "en", "zh-tw", "id", "hi", "pt-br"]
        );
        let bank = VoiceBank::from_index(mock_index());
        for locale in RECORDED_VOICE_LOCALES {
            let picked = bank
                .pick("goodMorning", "normal", "morning", locale)
                .unwrap_or_else(|| panic!("missing clip for {locale}"));
            assert_eq!(
                picked,
                format!("assets/audio/alarm/{locale}/normal/goodMorning/morning/1.m4a")
            );
        }
        assert_eq!(
            bank.pick("goodMorning", "normal", "morning", "zh")
                .expect("zh maps to zh-tw"),
            "assets/audio/alarm/zh-tw/normal/goodMorning/morning/1.m4a"
        );
    }

    #[test]
    fn pick_falls_back_through_tod_kind_and_style() {
        let bank = VoiceBank::from_index(mock_index());
        assert_eq!(
            bank.pick("task", "normal", "night", "ja")
                .expect("tod fallback"),
            "assets/audio/alarm/ja/normal/task/daytime/1.m4a"
        );
        assert_eq!(
            bank.pick("nonexistent", "normal", "morning", "ja")
                .expect("kind fallback"),
            "assets/audio/alarm/ja/normal/goodMorning/morning/1.m4a"
        );
        assert_eq!(
            bank.pick("goodMorning", "unknown-style", "morning", "ja")
                .expect("style fallback"),
            "assets/audio/alarm/ja/normal/goodMorning/morning/1.m4a"
        );
        assert!(
            VoiceBank::new()
                .pick("goodMorning", "normal", "morning", "ja")
                .is_none()
        );
    }

    #[test]
    fn load_reads_catalog_from_asset_store() {
        let bank = VoiceBank::from_index(mock_index());
        let json = serde_json::to_string(bank.index()).expect("serialize fixture");
        let mut store = MemStore::new();
        store.insert(VOICE_BANK_INDEX_PATH, json);
        let loaded = VoiceBank::load(&store).expect("load");
        assert_eq!(
            loaded.pick("goodMorning", "normal", "morning", "pt-br"),
            Some("assets/audio/alarm/pt-br/normal/goodMorning/morning/1.m4a")
        );
    }

    #[test]
    fn asset_rel_path_strips_layer_prefixes() {
        assert_eq!(
            asset_rel_path("assets/audio/alarm/ja/1.m4a"),
            "audio/alarm/ja/1.m4a"
        );
        assert_eq!(
            asset_rel_path("/assets/audio/alarm/ja/1.m4a"),
            "audio/alarm/ja/1.m4a"
        );
        assert_eq!(
            asset_rel_path("audio/alarm/ja/1.m4a"),
            "audio/alarm/ja/1.m4a"
        );
    }

    #[test]
    fn env_path_replaces_supported_audio_extensions() {
        assert_eq!(
            env_path_for("assets/audio/alarm/ja/1.m4a").as_deref(),
            Some("assets/audio/alarm/ja/1.env.json")
        );
        assert_eq!(
            env_path_for("assets/audio/a.WAV").as_deref(),
            Some("assets/audio/a.env.json")
        );
        assert_eq!(env_path_for("assets/audio/a.txt"), None);
        assert_eq!(env_path_for("no-extension"), None);
        assert_eq!(env_path(None), None);
        assert_eq!(
            env_path(Some("assets/audio/x.mp3")).as_deref(),
            Some("assets/audio/x.env.json")
        );
    }

    #[test]
    fn envelope_json_parses_and_looks_up_timestamps() {
        let json = r#"{"durationMs":100,"windowMs":20.0,"envelope":[0.0,0.25,0.5,0.75,1.0]}"#;
        let envelope = parse_envelope_json(json).expect("parse envelope");
        assert_eq!(envelope.frame_ms, 20);
        assert_eq!(envelope.samples, vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(envelope.sample_at(0), 0.0);
        assert_eq!(envelope.sample_at(25), 0.25);
        assert_eq!(envelope.sample_at(45), 0.5);
        assert_eq!(envelope.sample_at(65), 0.75);
        assert_eq!(envelope.sample_at(85), 1.0);
        assert_eq!(envelope.sample_at(500), 0.0);
    }

    #[test]
    fn load_envelope_and_clip_read_through_asset_store() {
        let mut store = MemStore::new();
        let clip = "assets/audio/alarm/ja/normal/goodMorning/morning/1.m4a";
        store.insert(
            "audio/alarm/ja/normal/goodMorning/morning/1.m4a",
            b"fake-m4a-bytes".to_vec(),
        );
        store.insert(
            "audio/alarm/ja/normal/goodMorning/morning/1.env.json",
            br#"{"windowMs":20.0,"envelope":[0.1,0.6,0.3]}"#.to_vec(),
        );

        let envelope = load_envelope(&store, clip)
            .expect("load envelope")
            .expect("envelope present");
        assert_eq!(envelope.frame_ms, 20);
        assert_eq!(envelope.sample_at(0), 0.1);
        assert_eq!(envelope.sample_at(25), 0.6);

        let loaded = load_clip(&store, clip).expect("load clip");
        assert_eq!(loaded.audio, b"fake-m4a-bytes");
        assert!(loaded.envelope.is_some());

        let missing_env_clip = "assets/audio/alarm/ja/other.m4a";
        store.insert("audio/alarm/ja/other.m4a", b"bytes".to_vec());
        assert!(
            load_envelope(&store, missing_env_clip)
                .expect("missing env is None")
                .is_none()
        );
        let loaded = load_clip(&store, missing_env_clip).expect("load clip without env");
        assert!(loaded.envelope.is_none());
    }

    #[test]
    fn prologue_paths_cover_all_recorded_locales() {
        assert_eq!(
            prologue_path("ja", 1),
            "assets/audio/prologue/jp/prologue_01.m4a"
        );
        assert_eq!(
            prologue_path("en", 9),
            "assets/audio/prologue/en/prologue_09.m4a"
        );
        assert_eq!(
            prologue_path("zh-tw", 2),
            "assets/audio/prologue/zh-tw/prologue_02.m4a"
        );
        assert_eq!(
            prologue_path("id", 3),
            "assets/audio/prologue/id-id/prologue_03.m4a"
        );
        assert_eq!(
            prologue_path("hi", 4),
            "assets/audio/prologue/hi-in/prologue_04.m4a"
        );
        assert_eq!(
            prologue_path("pt-br", 10),
            "assets/audio/prologue/pt-br/prologue_10.m4a"
        );
    }

    #[test]
    fn tap_voice_selector_matches_locale_style_then_falls_back_to_jp() {
        let files = vec![
            "assets/audio/tap_voice/en/asmr/en_asmr_motion_touch_A_001_01.m4a".to_owned(),
            "assets/audio/tap_voice/jp/normal/jp_normal_motion_touch_A_001_01.m4a".to_owned(),
        ];
        assert_eq!(
            select_tap_clip(&files, "motion_touch_A_001_active", "asmr", "en"),
            Some("assets/audio/tap_voice/en/asmr/en_asmr_motion_touch_A_001_01.m4a")
        );
        assert_eq!(
            select_tap_clip(&files, "motion_touch_A_001_idle", "normal", "hi"),
            Some("assets/audio/tap_voice/jp/normal/jp_normal_motion_touch_A_001_01.m4a")
        );
        assert_eq!(select_tap_clip(&files, "", "normal", "en"), None);
    }

    #[test]
    #[ignore = "requires local .assets/"]
    fn loads_real_voicebank_clips_from_assets() {
        let discovered = shared::FsAssetStore::discover();
        let base = if discovered.join("_index").is_dir() {
            discovered
        } else {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.assets")
        };
        let store = shared::FsAssetStore::new(base);
        let bank = VoiceBank::load(&store).expect("load voicebank index");
        for locale in RECORDED_VOICE_LOCALES {
            let clip = bank
                .pick("goodMorning", "normal", "morning", locale)
                .unwrap_or_else(|| panic!("missing real clip for {locale}"));
            let loaded = load_clip(&store, clip).expect("load real clip");
            assert!(!loaded.audio.is_empty(), "clip {clip} should have bytes");
            if let Some(envelope) = loaded.envelope {
                assert_eq!(envelope.frame_ms, 20);
                assert!(!envelope.is_empty());
            }
        }
    }
}
